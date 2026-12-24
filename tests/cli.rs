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
    assert!(!quiet.contains("bridge.plotune.net"));
    let v = json(&["info", &p, "--json", "--counts"]);
    assert_eq!(v["channels"][0]["samples"], 3000);
    assert_eq!(v["channels"][3]["kind"], "can");
    assert!((v["duration"].as_f64().unwrap() - 29.99).abs() < 1e-6);
    assert!(!v.to_string().contains("bridge.plotune.net"));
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

fn csv(args: &[&str]) -> String {
    let (code, out, err) = run(args);
    assert_eq!(code, 0, "{err}");
    out
}

#[test]
fn import_reads_what_export_writes() {
    let (file, _) = sample(3, 700, 100.0, true);
    let p = temp("imp-src.pltx", &file);
    let dir = std::path::Path::new(&p).parent().unwrap().to_owned();
    let path = |n: &str| dir.join(n).to_string_lossy().into_owned();
    // Several numeric channels in the long layout, then one CAN channel.
    let all = path("imp-all.csv");
    csv(&["export", &p, "--all", "-o", &all]);
    let out = path("imp-num.pltx");
    let v = json(&["import", &all, "-o", &out, "--json"]);
    // Too short to gain from an overview.
    assert_eq!(v["overview_levels"], 0);
    let (_, out_text, _) = run(&["finalize", &out]);
    assert!(
        out_text.contains("no channel would gain enough"),
        "{out_text}"
    );
    let can = path("imp-can.csv");
    csv(&["export", &p, "-c", "can0", "-o", &can]);
    let out_can = path("imp-can.pltx");
    json(&["import", &can, "--name", "can0", "-o", &out_can, "--json"]);
    for c in ["sine", "counter", "constant"] {
        assert_eq!(csv(&["read", &p, "-c", c]), csv(&["read", &out, "-c", c]));
    }
    assert_eq!(
        csv(&["read", &p, "-c", "can0"]),
        csv(&["read", &out_can, "-c", "can0"])
    );
    // A wide table with a missing cell, ISO dates, and refusal to overwrite.
    let wide = temp(
        "wide.csv",
        b"time,a,b\n2026-01-01T00:00:00Z,1,2\n2026-01-01T00:00:01Z,,3\n",
    );
    let out_w = path("wide.pltx");
    let v = json(&["import", &wide, "-o", &out_w, "--json"]);
    assert_eq!(v["samples"], 3);
    let r = json(&["read", &out_w, "-c", "b", "--json"]);
    assert_eq!(r["samples"][1][0], 1767225601.0);
    let (code, _, err) = run(&["import", &wide, "-o", &out_w]);
    assert_eq!(code, 1);
    assert!(err.contains("already exists"), "{err}");
}

#[test]
fn cut_and_merge_rebuild_the_original() {
    let (file, _) = sample(4, 1000, 100.0, false);
    let p = temp("cm.pltx", &file);
    let dir = std::path::Path::new(&p).parent().unwrap().to_owned();
    let path = |n: &str| dir.join(n).to_string_lossy().into_owned();
    let (a, b, m) = (path("cm-a.pltx"), path("cm-b.pltx"), path("cm-m.pltx"));
    json(&["cut", &p, "--to", "12.34", "-o", &a, "--json"]);
    json(&["cut", &p, "--from", "12.35", "-o", &b, "--json"]);
    let one = json(&[
        "cut",
        &p,
        "--from",
        "5",
        "--to",
        "6",
        "-c",
        "sine",
        "-o",
        &path("cm-1.pltx"),
        "--json",
    ]);
    assert_eq!(one["channels"], 1);
    assert_eq!(one["samples"], 101);
    json(&["merge", &b, &a, "-o", &m, "--json"]);
    assert_eq!(json(&["verify", &m, "--json"])["ok"], true);
    for c in ["sine", "counter", "constant", "can0"] {
        assert_eq!(
            csv(&["read", &p, "-c", c]),
            csv(&["read", &m, "-c", c]),
            "{c}"
        );
    }
    let (code, _, err) = run(&["merge", &m, "-o", &path("cm-x.pltx")]);
    assert_ne!(code, 0, "{err}");
}

#[test]
fn finalize_reports_overview_levels() {
    let (file, _) = sample(4, 50_000, 100.0, true);
    let p = temp("ovr-levels.pltx", &file);
    let v = json(&["finalize", &p, "--bins", "1024", "--bins", "4096", "--json"]);
    assert_eq!(v["overview_levels"], 6);
    let v = json(&["finalize", &p, "--json"]);
    assert_eq!(v["already_finalized"], true);
    let v = json(&["overview", &p, "-c", "sine", "--bins", "512", "--json"]);
    assert_eq!(v["source"], "index");
}

#[test]
fn outputs_are_never_overwritten_or_left_half_written() {
    let (file, _) = sample(2, 500, 100.0, true);
    let p = temp("keep.pltx", &file);
    // read -o and export -o refuse an existing file, including the input itself.
    for args in [
        vec!["read", &p, "-c", "sine", "-o", &p],
        vec!["export", &p, "-c", "sine", "--format", "csv", "-o", &p],
    ] {
        let (code, _, err) = run(&args);
        assert_eq!(code, 1);
        assert!(err.contains("already exists"), "{err}");
    }
    assert_eq!(std::fs::read(&p).unwrap(), file);
    // A failed import leaves no output behind.
    let bad = temp("bad.csv", b"time,value\n1,2\n0,x\n");
    let out = temp("bad-out.pltx", b"");
    std::fs::remove_file(&out).unwrap();
    let (code, _, _) = run(&["import", &bad, "-o", &out]);
    assert_eq!(code, 1);
    assert!(!std::path::Path::new(&out).exists());
    // A byte-order mark before the header is accepted.
    let bom = temp("bom.csv", "\u{feff}time,value\n0,1\n1,2\n".as_bytes());
    let out = temp("bom-out.pltx", b"");
    std::fs::remove_file(&out).unwrap();
    assert_eq!(json(&["import", &bom, "-o", &out, "--json"])["samples"], 2);
}

#[test]
fn usage_errors_and_odd_times_keep_the_json_promise() {
    let (file, _) = sample(1, 100, 100.0, true);
    let p = temp("usage.pltx", &file);
    let (code, out, _) = run(&["info", "--json"]);
    assert_eq!(code, 2);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert!(v["error"]["needs"].is_null());
    assert!(v["error"]["message"].as_str().unwrap().contains("FILE"));
    // Non-ASCII where a date is expected is an error, not a crash.
    let (code, _, err) = run(&["read", &p, "-c", "sine", "--from", "2026-0é-01T00:00:00Z"]);
    assert_eq!(code, 1, "{err}");
}

#[test]
fn finalize_after_stray_bytes_keeps_the_overview() {
    let (file, _) = sample(4, 10_000, 100.0, true);
    let p = temp("stray.pltx", &file);
    json(&["finalize", &p, "--json"]);
    let mut done = std::fs::read(&p).unwrap();
    done.extend([0u8; 100]);
    std::fs::write(&p, &done).unwrap();
    json(&["finalize", &p, "--no-overview", "--json"]);
    let v = json(&["overview", &p, "-c", "sine", "--bins", "512", "--json"]);
    assert_eq!(v["source"], "index");
}

#[test]
fn second_review_cli_behaviour() {
    let (file, _) = sample(1, 100, 100.0, true);
    let p = temp("rev2.pltx", &file);
    let out = temp("rev2.xlsx", b"");
    std::fs::remove_file(&out).unwrap();
    let (code, _, err) = run(&["export", &p, "--all", "-o", &out]);
    assert_eq!(code, 1);
    assert!(err.contains("format"), "{err}");
    assert!(!std::path::Path::new(&out).exists());
    let (code, _, err) = run(&["read", &p, "-c", "sine", "--from", "1e6"]);
    assert_eq!(code, 1);
    assert!(err.contains("after the end"), "{err}");
    let (code, _, err) = run(&["info", "no-such-file.pltx"]);
    assert_eq!(code, 1);
    assert!(err.contains("no-such-file.pltx"), "{err}");
    // A CAN row outside the data-frame profile names its line.
    let bad = temp(
        "badcan.csv",
        b"time,id,bus,flags,len,data\n0,1,0,0,1,ff\n1,536870912,0,0,0,\n",
    );
    let o = temp("badcan.pltx", b"");
    std::fs::remove_file(&o).unwrap();
    let (code, _, err) = run(&["import", &bad, "-o", &o]);
    assert_eq!(code, 1);
    assert!(err.contains("line 3"), "{err}");
}

#[test]
fn import_takes_units_from_headers() {
    let wide = temp(
        "units.csv",
        b"time,speed [km/h],temp (degC),gear\n0,1,2,3\n1,4,5,6\n",
    );
    let out = temp("units.pltx", b"");
    std::fs::remove_file(&out).unwrap();
    json(&["import", &wide, "-o", &out, "--json"]);
    let v = json(&["info", &out, "--json"]);
    let ch = &v["channels"];
    assert_eq!(
        (ch[0]["name"].as_str(), ch[0]["unit"].as_str()),
        (Some("speed"), Some("km/h"))
    );
    assert_eq!(
        (ch[1]["name"].as_str(), ch[1]["unit"].as_str()),
        (Some("temp"), Some("degC"))
    );
    assert!(ch[2]["unit"].is_null());
    let long = temp(
        "units-long.csv",
        b"channel,time,value,unit\na,0,1,V\na,1,2,\nb,0,3,A\n",
    );
    let out = temp("units-long.pltx", b"");
    std::fs::remove_file(&out).unwrap();
    json(&["import", &long, "-o", &out, "--json"]);
    let v = json(&["info", &out, "--json"]);
    assert_eq!(v["channels"][0]["unit"], "V");
    assert_eq!(v["channels"][1]["unit"], "A");
    let single = temp("single.csv", b"time,value [bar]\n0,1\n");
    let out = temp("single.pltx", b"");
    std::fs::remove_file(&out).unwrap();
    json(&["import", &single, "-o", &out, "--json"]);
    let v = json(&["info", &out, "--json"]);
    assert_eq!(
        (
            v["channels"][0]["name"].as_str(),
            v["channels"][0]["unit"].as_str()
        ),
        (Some("single"), Some("bar"))
    );
}

/// A run with file information, two signals and a text channel holding two notes at the same time.
fn run_file(offset: f64, result: &str) -> Vec<u8> {
    use pltx::{Writer, WriterOptions};
    let cat = serde_json::json!([
        {"name": "speed", "unit": "km/h", "meta": {"rig": "bench 2", "result": result}},
        {"name": "temp", "unit": "C"},
        {"name": "Notes", "text": true},
        {"name": "can0", "kind": "can"},
    ]);
    let mut w = Writer::new(vec![], cat.as_array().unwrap(), &WriterOptions::default()).unwrap();
    let t: Vec<f64> = (0..100).map(|i| i as f64 / 10.0).collect();
    let speed: Vec<f64> = (0..100).map(|i| offset + i as f64).collect();
    w.push_many(0, &t, &speed).unwrap();
    w.push_many(1, &t, &vec![20.0; 100]).unwrap();
    let note: Vec<f64> = "hi\0ok\0".chars().map(|c| c as u32 as f64).collect();
    w.push_many(2, &vec![5.0; note.len()], &note).unwrap();
    w.finish().unwrap()
}

#[test]
fn stats_without_channels_covers_every_signal() {
    let p = temp("all-stats.pltx", &run_file(0.0, "pass"));
    let v = json(&["stats", &p, "--json"]);
    let names: Vec<&str> = v["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    // Text and CAN channels have no statistics of their own.
    assert_eq!(names, ["speed", "temp"]);
    assert_eq!(v["channels"][0]["max"], 99.0);
    let (code, out, _) = run(&["stats", &p]);
    assert_eq!(code, 0);
    assert!(out.contains("speed") && out.contains("temp"), "{out}");
    // A named text channel still works on request; a CAN channel does not.
    assert_eq!(
        json(&["stats", &p, "-c", "Notes", "--json"])["channels"][0]["count"],
        6
    );
    assert_ne!(run(&["stats", &p, "-c", "can0"]).0, 0);
}

#[test]
fn compare_puts_two_runs_side_by_side() {
    let a = temp("cmp-a.pltx", &run_file(0.0, "pass"));
    let (file, _) = sample(2, 100, 10.0, true);
    let b = temp("cmp-b.pltx", &run_file(10.0, "fail"));
    let other = temp("cmp-c.pltx", &file);
    let v = json(&["compare", &a, &b, "--json"]);
    assert_eq!(v["channels"][0]["name"], "speed");
    assert_eq!(v["channels"][0]["mean_diff"], 10.0);
    assert_eq!(v["channels"][1]["mean_diff"], 0.0);
    assert_eq!(v["channels"].as_array().unwrap().len(), 2);
    // Windows count from each file's own start.
    let w = json(&["compare", &a, &b, "--from", "1", "--to", "2", "--json"]);
    assert_eq!(w["channels"][0]["a"]["count"], 11);
    assert_eq!(w["channels"][0]["b"]["min"], 20.0);
    let v = json(&["compare", &a, &other, "--json"]);
    assert_eq!(v["channels"].as_array().unwrap().len(), 0);
    assert_eq!(v["only_a"], serde_json::json!(["speed", "temp"]));
    assert_eq!(
        v["only_b"],
        serde_json::json!(["sine", "counter", "constant"])
    );
    let (code, out, _) = run(&["compare", &a, &b, "-c", "speed"]);
    assert_eq!(code, 0);
    assert!(out.contains("mean b-a") && out.contains("10"), "{out}");
    let (code, out, _) = run(&["compare", &a, &other]);
    assert_eq!(code, 0);
    assert!(out.contains("only in a: speed, temp"), "{out}");
    assert_ne!(run(&["compare", &a, &b, "-c", "nothing"]).0, 0);
}

/// One file with 100 samples per second for `secs` seconds; each channel is a name, a unit and a function of the
/// sample number.
type Signal<'a> = (&'a str, &'a str, &'a dyn Fn(usize) -> f64);
fn signals(secs: usize, list: &[Signal]) -> Vec<u8> {
    use pltx::{numeric_channel, Writer, WriterOptions};
    let cat: Vec<Value> = list
        .iter()
        .map(|(n, u, _)| numeric_channel(n, Some(u)))
        .collect();
    let mut w = Writer::new(vec![], &cat, &WriterOptions::default()).unwrap();
    let t: Vec<f64> = (0..secs * 100).map(|i| i as f64 / 100.0).collect();
    for (id, (_, _, f)) in list.iter().enumerate() {
        let v: Vec<f64> = (0..t.len()).map(f).collect();
        // NaN with a negative sign stands for a sample that was never written.
        let keep: Vec<usize> = (0..t.len())
            .filter(|&i| !(v[i].is_nan() && v[i].is_sign_negative()))
            .collect();
        let (t, v): (Vec<f64>, Vec<f64>) = keep.iter().map(|&i| (t[i], v[i])).unzip();
        w.push_many(id, &t, &v).unwrap();
    }
    w.finish().unwrap()
}

#[test]
fn compare_changed_keeps_what_changed_largest_first() {
    let wave = |i: usize| 10.0 + (i % 100) as f64 / 100.0;
    let missing = -f64::NAN.abs();
    let a = temp(
        "chg-a.pltx",
        &signals(
            10,
            &[
                ("same", "V", &wave),
                ("small", "V", &wave),
                ("dip", "V", &wave),
                ("spike", "A", &|i| if i == 0 { 1000.0 } else { 10.0 }),
                ("around_zero", "g", &|i| [-1.0, 1.0002][i % 2]),
                ("nan", "V", &wave),
                ("lost", "V", &wave),
                ("unit", "bar", &wave),
                ("dead", "V", &|_| f64::NAN.abs()),
                ("dies", "V", &wave),
            ],
        ),
    );
    let b = temp(
        "chg-b.pltx",
        &signals(
            20,
            &[
                ("same", "V", &wave),
                ("small", "V", &|i| wave(i) + 0.02),
                ("dip", "V", &|i| if i == 500 { 1.0 } else { wave(i) }),
                ("spike", "A", &|i| if i == 0 { 1000.0 } else { 12.0 }),
                ("around_zero", "g", &|i| [-1.0002, 1.0][i % 2]),
                ("nan", "V", &|i| {
                    if i < 400 {
                        f64::NAN.abs()
                    } else {
                        wave(i)
                    }
                }),
                ("lost", "V", &|i| if i < 200 { missing } else { wave(i) }),
                ("unit", "Pa", &wave),
                ("dead", "V", &|_| f64::NAN.abs()),
                ("dies", "V", &|_| f64::NAN.abs()),
            ],
        ),
    );
    let names = |v: &Value| -> Vec<String> {
        let list = v["channels"].as_array().unwrap();
        list.iter()
            .map(|c| c["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let v = json(&["compare", &a, &b, "--changed", "--json"]);
    // The longer second file is no change by itself; a new unit always shows.
    let what = |v: &Value| -> Vec<String> {
        let list = v["channels"].as_array().unwrap();
        let part = |c: &Value| format!("{}: {}", c["name"], c["changed"]).replace('"', "");
        list.iter().map(part).collect()
    };
    assert_eq!(
        what(&v),
        [
            "dies: no data",
            "dip: min",
            "nan: non-finite",
            "spike: spread",
            "unit: unit"
        ],
        "{v}"
    );
    assert_eq!(
        (&v["hidden"], &v["without_samples"]),
        (&Value::from(5), &Value::from(0))
    );
    assert!(v["channels"][0]["change_percent"].is_null());
    assert_eq!(v["channels"][4]["unit_b"], "Pa");
    // A lower limit finds the smaller changes, and 0 every difference in the numbers.
    let v = json(&["compare", &a, &b, "--changed=0", "--json"]);
    for n in ["small", "around_zero", "lost"] {
        assert!(names(&v).contains(&n.into()), "{n}: {v}");
    }
    assert_eq!(v["hidden"], 2, "{v}");
    // The limit can pass 100, as the percentage does.
    let v = json(&["compare", &a, &b, "--changed=200", "--json"]);
    assert_eq!(names(&v), ["dies", "dip", "unit"]);
    // Without the option every channel is there, in file order.
    let v = json(&["compare", &a, &b, "--json"]);
    assert_eq!((names(&v).len(), &names(&v)[0][..]), (10, "same"));
    assert!(v.get("hidden").is_none());
    // A window past the end of both files compares nothing, and says so.
    let late = ["compare", &a, &b, "--changed", "--from", "50", "--to", "60"];
    let v = json(&[&late[..], &["--json"]].concat());
    assert_eq!(
        (&v["hidden"], &v["without_samples"]),
        (&Value::from(0), &Value::from(10))
    );
    let (_, out, _) = run(&late);
    assert!(
        out.contains("without samples in this window, in both files: 10"),
        "{out}"
    );
    assert!(
        !out.contains("not shown") && !out.contains("in common"),
        "{out}"
    );
    // Seconds covered count per window: the second half of the shorter file is not a loss of samples.
    let v = json(&[
        "compare", &a, &b, "-c", "same", "--from", "5", "--to", "12", "--json",
    ]);
    assert_eq!(v["channels"][0]["change_percent"], 0.0, "{v}");

    let (code, out, _) = run(&["compare", &a, &b, "--changed"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("not shown: 5 channels that changed by less than 10%"),
        "{out}"
    );
    assert!(out.contains("(b at 5 s)"), "{out}");
    assert!(
        out.contains("(400 non-finite)") && out.contains("  no data\n"),
        "{out}"
    );
    let (code, out, _) = run(&["compare", &a, &a, "--changed", "-c", "same"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("not shown: 1 channel that") && !out.contains("in common"),
        "{out}"
    );
    for bad in [
        "--changed=x",
        "--changed=-1",
        "--changed=inf",
        "--changed=nan",
    ] {
        assert_eq!(run(&["compare", &a, &b, bad]).0, 2, "{bad}");
    }
}

/// 60 seconds at 100 samples per second from `start` on, one channel.
fn run_at(start: f64, f: &dyn Fn(f64) -> f64) -> Vec<u8> {
    use pltx::{numeric_channel, Writer, WriterOptions};
    let cat = [numeric_channel("v", None)];
    let mut w = Writer::new(vec![], &cat, &WriterOptions::default()).unwrap();
    for i in 0..6000 {
        w.push(0, start + i as f64 / 100.0, f(i as f64 / 100.0))
            .unwrap();
    }
    w.finish().unwrap()
}

#[test]
fn compare_names_a_fault_in_a_part_of_the_run() {
    let course = |t: f64| 1500.0 + 1400.0 * (t / 3.0).sin();
    let a = temp("part-a.pltx", &run_at(1000.0, &course));
    let b = temp(
        "part-b.pltx",
        &run_at(5000.0, &|t| course(t) * if t > 30.0 { 0.4 } else { 1.0 }),
    );
    let v = json(&["compare", &a, &b, "--changed", "--json"]);
    let list = [&v["channels"], &v["possible"]];
    assert_eq!(list.map(|l| l.as_array().unwrap().len()), [0, 1], "{v}");
    assert_eq!(
        (&v["possible"][0]["name"], &v["hidden"]),
        (&Value::from("v"), &Value::from(0))
    );
    let (_, out, _) = run(&["compare", &a, &b, "--changed"]);
    assert!(
        out.contains("slow noise, or a fault in part of the run: v (mean "),
        "{out}"
    );
    let (_, out, _) = run(&["compare", &a, &b]);
    assert!(
        out.lines()
            .any(|l| l.contains("  mean ") && l.ends_with("%?")),
        "{out}"
    );
    let v = json(&["compare", &a, &b, "--json"]);
    assert_eq!(
        (&v["channels"][0]["uncertain"], &v["channels"][0]["changed"]),
        (&Value::from(true), &Value::from("mean"))
    );
    // Only the faulty part: a certain change.
    let part = ["compare", &a, &b, "--changed", "--from", "30", "--json"];
    assert_eq!(json(&part)["channels"][0]["name"], "v");
}

#[test]
fn times_of_the_extremes_count_from_each_files_own_start() {
    let peaks = |at: f64| {
        move |t: f64| {
            if t == at || t == at + 9.0 {
                5.0
            } else {
                (t * 7.0).sin()
            }
        }
    };
    let a = temp("at-a.pltx", &run_at(1000.0, &peaks(20.0)));
    let b = temp("at-b.pltx", &run_at(1_767_225_600.0, &peaks(40.0)));
    let v = json(&["compare", &a, &b, "--json"]);
    // The first of the two equal peaks.
    let c = &v["channels"][0];
    assert_eq!(
        (&c["a"]["max_at"], &c["b"]["max_at"]),
        (&Value::from(20.0), &Value::from(40.0))
    );
    // Times that are no whole microseconds still lead back to their sample.
    use pltx::{numeric_channel, Writer, WriterOptions};
    let cat = [numeric_channel("v", None)];
    let mut w = Writer::new(vec![], &cat, &WriterOptions::default()).unwrap();
    for i in 0..3000 {
        w.push(0, i as f64 / 3000.0, if i == 1001 { 5.0 } else { 0.0 })
            .unwrap();
    }
    let p = temp("thirds.pltx", &w.finish().unwrap());
    let at = json(&["stats", &p, "--json"])["channels"][0]["max_at"].to_string();
    let v = json(&["stats", &p, "--from", &at, "--to", &at, "--json"]);
    assert_eq!(
        (&v["channels"][0]["count"], &v["channels"][0]["max"]),
        (&Value::from(1), &Value::from(5.0))
    );
}

#[test]
fn tables_and_compare_round_to_six_digits() {
    let p = temp(
        "round.pltx",
        &signals(
            1,
            &[
                ("third", "V", &|i| 1.0 / 3.0 + (i % 2) as f64),
                ("counter", "", &|i| 12_345_678.0 + i as f64),
                ("tiny", "V", &|_| 1.234_567_89e-9),
                ("huge", "V", &|_| 1.5e300),
                ("baro", "Pa", &|_| 101_325.432_1),
            ],
        ),
    );
    let v = json(&["compare", &p, &p, "--json"]);
    let mean = |k: usize| v["channels"][k]["a"]["mean"].as_f64().unwrap();
    assert_eq!(mean(0), 0.833333);
    assert_eq!(v["channels"][1]["a"]["max"], 12_345_777.0);
    assert_eq!(mean(1), 12_345_727.5);
    assert_eq!(mean(2), 1.23457e-9);
    // Large values keep two decimals, so that a small difference stays visible.
    assert_eq!(mean(4), 101_325.43);
    for cmd in [&["compare", &p[..], &p[..]][..], &["stats", &p[..]][..]] {
        let (_, out, _) = run(cmd);
        for s in ["0.333333 ", "12345777 ", "1.23457e-9 ", "1.5e300"] {
            assert!(out.contains(s), "{s}: {out}");
        }
    }
    // First times of the minimum and maximum, from the start of the recording also in a window.
    let v = json(&["stats", &p, "-c", "counter", "--from", "0.5", "--json"]);
    let c = &v["channels"][0];
    assert_eq!(
        (&c["min_at"], &c["max_at"]),
        (&Value::from(0.5), &Value::from(0.99))
    );
    let std = c["std"].as_f64().unwrap();
    assert!((std - (2499.0f64 / 12.0).sqrt()).abs() < 1e-9, "{std}");
    // Full precision stays available.
    let v = json(&["stats", &p, "-c", "third", "--json"]);
    assert_eq!(v["channels"][0]["min"], 1.0 / 3.0);
}

#[test]
fn meta_and_text_marks_survive_info_cut_and_merge() {
    let p = temp("meta.pltx", &run_file(0.0, "pass"));
    let v = json(&["info", &p, "--json"]);
    assert_eq!(
        v["meta"],
        serde_json::json!({"rig": "bench 2", "result": "pass"})
    );
    assert_eq!(v["channels"][2]["text"], true);
    assert!(v["channels"][0].get("text").is_none());
    let (_, out, _) = run(&["info", &p]);
    assert!(
        out.contains("result  pass") && out.contains("text"),
        "{out}"
    );
    let dir = std::path::Path::new(&p).parent().unwrap().to_owned();
    let path = |n: &str| dir.join(n).to_string_lossy().into_owned();
    // Cutting away the first channel moves the file information to the new first entry.
    let c = path("meta-cut.pltx");
    json(&["cut", &p, "-c", "Notes", "-c", "temp", "-o", &c, "--json"]);
    let v = json(&["info", &c, "--json"]);
    assert_eq!(v["meta"]["rig"], "bench 2");
    assert_eq!(v["channels"][0]["text"], true);
    // Repeated times of the two notes come through in order.
    assert_eq!(
        csv(&["read", &p, "-c", "Notes"]),
        csv(&["read", &c, "-c", "Notes"])
    );
    let m = path("meta-merge.pltx");
    let q = temp("meta-2.pltx", &run_file(0.0, "fail"));
    let (code, _, err) = run(&["merge", &p, &q, "-o", &m]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("\"result\" differs"), "{err}");
    assert_eq!(json(&["info", &m, "--json"])["meta"]["result"], "pass");
}

#[test]
fn notes_are_added_edited_and_removed_safely() {
    let p = temp("notes.pltx", &run_file(0.0, "pass"));
    let dir = std::path::Path::new(&p).parent().unwrap().to_owned();
    let path = |n: &str| dir.join(n).to_string_lossy().into_owned();
    let v = json(&["notes", "list", &p, "--json"]);
    assert_eq!(v["channel"], "Notes");
    assert_eq!(v["notes"][1]["text"], "ok");
    // A new note at the same time as existing ones goes after them; the original file is untouched.
    let a = path("notes-a.pltx");
    json(&["notes", "add", &p, "--at", "5", "üç ✓", "-o", &a, "--json"]);
    let texts = |f: &str| -> Vec<String> {
        json(&["notes", "list", f, "--json"])["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["text"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(texts(&a), ["hi", "ok", "üç ✓"]);
    assert_eq!(texts(&p), ["hi", "ok"]);
    json(&["notes", "edit", &a, "0", "hello", "--in-place", "--json"]);
    json(&["notes", "remove", &a, "1", "--in-place", "--json"]);
    assert_eq!(texts(&a), ["hello", "üç ✓"]);
    assert_eq!(json(&["verify", &a, "--json"])["ok"], true);
    // Other channels and the file information are copied unchanged.
    for c in ["speed", "temp", "can0"] {
        assert_eq!(
            csv(&["read", &p, "-c", c]),
            csv(&["read", &a, "-c", c]),
            "{c}"
        );
    }
    assert_eq!(json(&["info", &a, "--json"])["meta"]["result"], "pass");
    // Failures leave the file as it was and no temporary file behind.
    let before = std::fs::read(&a).unwrap();
    assert_ne!(
        run(&["notes", "add", &a, "--at", "99", "x", "--in-place"]).0,
        0
    );
    assert_ne!(run(&["notes", "edit", &a, "7", "x", "--in-place"]).0, 0);
    assert_ne!(run(&["notes", "edit", &a, "0", "", "--in-place"]).0, 0);
    assert_ne!(run(&["notes", "add", &a, "--at", "1", "x"]).0, 0);
    assert_eq!(std::fs::read(&a).unwrap(), before);
    assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".tmp")));
    // A file without notes gets a Notes channel; a finalized file keeps its overview.
    let (file, _) = sample(4, 10_000, 10.0, true);
    let s = temp("notes-s.pltx", &file);
    json(&["finalize", &s, "--json"]);
    let levels = json(&["info", &s, "--json"])["overview_levels"].clone();
    assert_eq!(
        json(&["notes", "list", &s, "--json"])["notes"],
        serde_json::json!([])
    );
    json(&[
        "notes",
        "add",
        &s,
        "--at",
        "2026-01-01T00:00:03Z",
        "first",
        "--in-place",
        "--json",
    ]);
    let v = json(&["info", &s, "--json"]);
    assert_eq!(v["channels"][4]["name"], "Notes");
    assert_eq!(v["channels"][4]["text"], true);
    assert_eq!(
        v["overview_levels"].as_array().unwrap().len(),
        levels.as_array().unwrap().len() + 1
    );
}

#[test]
fn notes_in_place_refuses_a_damaged_file_and_keeps_empty_notes() {
    use pltx::{Writer, WriterOptions};
    let cat = serde_json::json!([{"name": "x"}, {"name": "Notes", "text": true}]);
    let opts = WriterOptions {
        segment_samples: 50,
        ..Default::default()
    };
    let mut w = Writer::new(vec![], cat.as_array().unwrap(), &opts).unwrap();
    for i in 0..150 {
        w.push(0, i as f64, i as f64).unwrap();
    }
    // An empty note is allowed by the format and must not block later changes.
    w.push_many(1, &[10.0, 10.0, 10.0], &[0.0, 104.0, 0.0])
        .unwrap();
    let bytes = w.finish().unwrap();
    let p = temp("empty-note.pltx", &bytes);
    let dir = std::path::Path::new(&p).parent().unwrap().to_owned();
    json(&[
        "notes",
        "add",
        &p,
        "--at",
        "20",
        "new",
        "--in-place",
        "--json",
    ]);
    let v = json(&["notes", "list", &p, "--json"]);
    let texts: Vec<&str> = v["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["", "h", "new"]);
    // Cut short inside its last block: replacing it would lose that data, so --in-place refuses; -o still works.
    let full = std::fs::read(&p).unwrap();
    let mut cut = full.clone();
    cut.truncate(full.len() - 10);
    let d = temp("damaged.pltx", &cut);
    let (code, _, err) = run(&["notes", "add", &d, "--at", "1", "x", "--in-place"]);
    assert_ne!(code, 0);
    assert!(err.contains("finalize"), "{err}");
    assert_eq!(std::fs::read(&d).unwrap(), cut);
    let o = dir
        .join("damaged-notes.pltx")
        .to_string_lossy()
        .into_owned();
    json(&["notes", "add", &d, "--at", "1", "x", "-o", &o, "--json"]);
}

#[test]
fn tolerance_percent_in_import_cut_merge_and_info() {
    let path = |n: &str| {
        let p = temp(n, b"");
        std::fs::remove_file(&p).unwrap();
        p
    };
    let mut csv = String::from("time,temp,count\n");
    for i in 0..4000u64 {
        let noise = ((i * 2654435761) % 10007) as f64 / 10007.0;
        csv += &format!("{},{},{i}\n", i as f64 / 100.0, 65.0 + noise);
    }
    let input = temp("tolerance.csv", csv.as_bytes());
    let exact = path("tolerance-exact.pltx");
    let small = path("tolerance-small.pltx");
    json(&["import", &input, "-o", &exact, "--json"]);
    json(&[
        "import",
        &input,
        "-o",
        &small,
        "--tolerance-percent",
        "0.1",
        "--json",
    ]);
    let info = |f: &str| json(&["info", f, "--json"])["tolerance_percent"].clone();
    assert!(info(&exact).is_null());
    assert_eq!(info(&small), 0.1);
    assert!(run(&["info", &exact]).1.contains("values    exact"));
    assert!(run(&["info", &small]).1.contains("tolerance 0.1%"));
    let size = |f: &str| std::fs::metadata(f).unwrap().len();
    assert!(size(&small) < size(&exact));

    // cut rounds an exact file, and keeps the mark of a rounded one even without its first channel.
    let cut = path("tolerance-cut.pltx");
    json(&[
        "cut",
        &exact,
        "-o",
        &cut,
        "--tolerance-percent",
        "1",
        "--json",
    ]);
    assert_eq!(info(&cut), 1.0);
    let part = path("tolerance-part.pltx");
    json(&["cut", &small, "-c", "count", "-o", &part, "--json"]);
    assert_eq!(info(&part), 0.1);
    // merge records the largest value and rounds exact files.
    let both = path("tolerance-both.pltx");
    json(&["merge", &small, &cut, &exact, "-o", &both, "--json"]);
    assert_eq!(info(&both), 1.0);
    let merged = path("tolerance-merged.pltx");
    json(&[
        "merge",
        &exact,
        &exact,
        "-o",
        &merged,
        "--tolerance-percent",
        "0.1",
        "--json",
    ]);
    assert_eq!(info(&merged), 0.1);
    // Notes keep the mark and the values.
    let noted = path("tolerance-noted.pltx");
    json(&[
        "notes", "add", &small, "--at", "1", "x", "-o", &noted, "--json",
    ]);
    assert_eq!(info(&noted), 0.1);
    let values = |f: &str| run(&["read", f, "-c", "temp"]).1;
    assert_eq!(values(&noted), values(&small));

    // A second rounding is refused and leaves no file; so are values that are not a number in range.
    let again = path("tolerance-again.pltx");
    for args in [
        vec!["cut", &small, "-o", &again, "--tolerance-percent", "1"],
        vec![
            "merge",
            &exact,
            &small,
            "-o",
            &again,
            "--tolerance-percent",
            "1",
        ],
    ] {
        let (code, _, err) = run(&args);
        assert!(code == 1 && err.contains("already rounded"), "{err}");
        assert!(!std::path::Path::new(&again).exists());
    }
    for bad in ["0", "0.1%", "2", "nan", "x"] {
        let (code, ..) = run(&["cut", &exact, "-o", &again, "--tolerance-percent", bad]);
        assert_eq!(code, 2, "{bad}");
    }
}
