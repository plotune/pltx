//! Commands that write new files: import, cut and merge.

use super::{channel, fail, open, time, window, Ctx, Fail, Res, Window};
use crate::format::CAN_WIDTH;
use crate::{finalize_with, FinalizeOptions, Kind, Reader, Source, Writer, WriterOptions};
use serde_json::{json, Value};
use std::path::Path;

/// One channel's samples: times and 8 (numeric) or 72 (CAN) bytes per sample.
#[derive(Default)]
struct Series {
    t: Vec<f64>,
    v: Vec<u8>,
}

/// Samples per segment when a command writes a whole file at once.
const CHUNK: usize = 1 << 20;

pub(super) fn widths(catalog: &[Value]) -> Res<Vec<usize>> {
    Ok(crate::parse_catalog(catalog)?
        .iter()
        .map(|c| if c.kind == Kind::Can { CAN_WIDTH } else { 8 })
        .collect())
}

pub(super) fn push(
    w: &mut Writer<impl std::io::Write>,
    id: usize,
    width: usize,
    t: &[f64],
    v: &[u8],
) -> Res<()> {
    if t.is_empty() {
        return Ok(());
    }
    if width == 8 {
        w.push_many(id, t, &crate::format::floats(v))?;
    } else {
        w.push_can_records(id, t, v)?;
    }
    Ok(())
}

/// Finish the file, add the overview, and report.
fn done(
    ctx: &Ctx,
    w: Writer<std::io::BufWriter<std::fs::File>>,
    out: &Path,
    channels: usize,
    samples: u64,
    overview: bool,
) -> Res<i32> {
    w.finish()?;
    let f = finalize_with(
        out,
        &FinalizeOptions {
            dry_run: false,
            overview: if overview { vec![1024] } else { vec![] },
            force: false,
        },
    )?;
    let r = Reader::open(crate::LocalFile::open(out)?)?;
    let size = f.size;
    if ctx.json {
        writeln_json(&json!({
            "output": out.display().to_string(), "channels": channels, "samples": samples,
            "segments": r.segments().len(), "overview_levels": f.overview_levels, "size": size,
        }))?;
    } else {
        let plural = |n: u64, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
        println!(
            "wrote {} ({}, {}, {}, {} bytes)",
            out.display(),
            plural(channels as u64, "channel"),
            plural(samples, "sample"),
            plural(r.segments().len() as u64, "segment"),
            size
        );
    }
    Ok(0)
}

fn writeln_json(v: &Value) -> Res<()> {
    use std::io::Write;
    writeln!(std::io::stdout(), "{v}")?;
    Ok(())
}

/// Write per-channel series (each sorted by time) in time chunks of about CHUNK samples, one segment each.
fn write_all(w: &mut Writer<impl std::io::Write>, widths: &[usize], series: &[Series]) -> Res<u64> {
    let mut all: Vec<f64> = series.iter().flat_map(|s| s.t.iter().copied()).collect();
    let total = all.len() as u64;
    if all.is_empty() {
        return Ok(0);
    }
    all.sort_unstable_by(f64::total_cmp);
    let mut edges: Vec<f64> = all.iter().step_by(CHUNK).skip(1).copied().collect();
    edges.dedup();
    let last = *all.last().unwrap();
    drop(all);
    let mut lo = f64::NEG_INFINITY;
    for k in 0..=edges.len() {
        let final_chunk = k == edges.len();
        let hi = if final_chunk { last } else { edges[k] };
        for (id, s) in series.iter().enumerate() {
            let a = s.t.partition_point(|&t| t < lo);
            let b = if final_chunk {
                s.t.len()
            } else {
                s.t.partition_point(|&t| t < hi)
            };
            push(
                w,
                id,
                widths[id],
                &s.t[a..b],
                &s.v[a * widths[id]..b * widths[id]],
            )?;
        }
        w.commit()?;
        lo = hi;
    }
    Ok(total)
}

/// Put the recording's `meta` and `tolerance_percent` on the first entry, where FORMAT.md keeps them, and nowhere else.
fn place_first(catalog: &mut [Value], meta: Option<Value>, tolerance: Option<f64>) {
    for e in catalog.iter_mut() {
        if let Some(o) = e.as_object_mut() {
            o.remove("meta");
            o.remove("tolerance_percent");
        }
    }
    if let Some(first) = catalog.first_mut() {
        if let Some(m) = meta {
            first["meta"] = m;
        }
        if let Some(p) = tolerance {
            first["tolerance_percent"] = json!(p);
        }
    }
    tidy(catalog);
}

/// Bring a catalog copied from an existing file within what the writer accepts, the way FORMAT.md tells readers to
/// treat it: `meta` keeps its string values under non-empty keys, and a `text` or `tolerance_percent` field that is not
/// a valid mark goes.
pub(super) fn tidy(catalog: &mut [Value]) {
    for (i, e) in catalog.iter_mut().enumerate() {
        let Some(o) = e.as_object_mut() else { continue };
        if i > 0 {
            o.remove("meta");
        }
        if i > 0
            || !o
                .get("tolerance_percent")
                .is_some_and(|p| p.as_f64().is_some_and(|p| p > 0.0))
        {
            o.remove("tolerance_percent");
        }
        if let Some(m) = o.get_mut("meta") {
            match m.as_object_mut() {
                Some(m) => m.retain(|k, v| !k.is_empty() && v.is_string()),
                None => {
                    o.remove("meta");
                }
            }
        }
        let numeric = o.get("kind").is_none_or(|k| k == "numeric");
        if o.get("text") != Some(&Value::Bool(true)) || !numeric || o.contains_key("enum") {
            o.remove("text");
        }
    }
}

pub(super) fn writer(
    out: &Path,
    catalog: &[Value],
    created: Option<f64>,
    tolerance_percent: Option<f64>,
) -> Res<Writer<std::io::BufWriter<std::fs::File>>> {
    Ok(Writer::create(
        out,
        catalog,
        &WriterOptions {
            created,
            segment_samples: usize::MAX,
            hint: true,
            tolerance_percent,
        },
    )?)
}

// ---- import ----

/// Split one CSV line, with double-quoted fields.
fn fields(line: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn time_of(s: &str, line: usize) -> Res<f64> {
    let s = s.trim();
    let b = s.as_bytes();
    let t = if s.is_ascii() && b.len() >= 10 && b[4] == b'-' && b[7] == b'-' {
        time::iso_to_unix(s)
    } else {
        s.parse::<f64>().ok().filter(|x| x.is_finite())
    };
    t.ok_or_else(|| {
        Fail(
            format!("line {line}: {s:?} is not a time (seconds or an ISO 8601 date)"),
            Value::Null,
            1,
        )
    })
}

fn number(s: &str, line: usize) -> Res<f64> {
    s.trim().parse::<f64>().map_err(|_| {
        Fail(
            format!("line {line}: {:?} is not a number", s.trim()),
            Value::Null,
            1,
        )
    })
}

fn unhex(s: &str, line: usize) -> Res<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 || !s.is_ascii() {
        return fail(format!("line {line}: CAN data {s:?} is not hex bytes"));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| {
                Fail(
                    format!("line {line}: CAN data {s:?} is not hex bytes"),
                    Value::Null,
                    1,
                )
            })
        })
        .collect()
}

/// Read a CSV file in one of the layouts `export` and `read` write: `time,value`, `channel,time,value`,
/// `time,id,bus,flags,len,data` (CAN), or a wide table with a time column and one column per channel.
pub fn import(
    ctx: &Ctx,
    input: &Path,
    name: Option<&str>,
    out: &Path,
    tolerance: Option<f64>,
    overview: bool,
) -> Res<i32> {
    let guard = super::Output::claim(out)?;
    let text = std::fs::read_to_string(input)
        .map_err(|e| Fail(format!("{}: {e}", input.display()), Value::Null, 1))?;
    // Spreadsheet programs often start a CSV file with a byte-order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.trim_end_matches('\r')))
        .filter(|(_, l)| !l.trim().is_empty());
    let Some((_, head)) = lines.next() else {
        return fail("the CSV file is empty");
    };
    let head: Vec<String> = fields(head).iter().map(|h| h.trim().to_owned()).collect();
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data".into());
    let lower: Vec<String> = head.iter().map(|h| h.to_lowercase()).collect();
    let long =
        lower == ["channel", "time", "value"] || lower == ["channel", "time", "value", "unit"];
    let (catalog, series): (Vec<Value>, Vec<Series>) = if long {
        let mut names: Vec<String> = vec![];
        let mut units: Vec<Option<String>> = vec![];
        let mut series: Vec<Series> = vec![];
        for (n, l) in lines {
            let f = fields(l);
            if f.len() != head.len() {
                return fail(format!("line {n}: expected {} fields", head.len()));
            }
            let id = match names.iter().position(|x| *x == f[0]) {
                Some(i) => i,
                None => {
                    names.push(f[0].clone());
                    units.push(None);
                    series.push(Series::default());
                    names.len() - 1
                }
            };
            if let Some(u) = f.get(3).map(|u| u.trim()).filter(|u| !u.is_empty()) {
                match &units[id] {
                    Some(prev) if prev != u => {
                        return fail(format!(
                            "line {n}: channel {:?} has unit {u:?} here and {prev:?} earlier",
                            f[0]
                        ))
                    }
                    _ => units[id] = Some(u.to_owned()),
                }
            }
            series[id].t.push(time_of(&f[1], n)?);
            series[id].v.extend(number(&f[2], n)?.to_le_bytes());
        }
        let cat = names
            .iter()
            .zip(&units)
            .map(|(n, u)| crate::numeric_channel(n, u.as_deref()))
            .collect();
        (cat, series)
    } else if lower == ["time", "id", "bus", "flags", "len", "data"] {
        let mut s = Series::default();
        for (n, l) in lines {
            let f = fields(l);
            if f.len() != 6 {
                return fail(format!("line {n}: expected 6 fields"));
            }
            let int = |x: &str| {
                x.trim().parse::<u32>().map_err(|_| {
                    Fail(
                        format!("line {n}: {x:?} is not a whole number"),
                        Value::Null,
                        1,
                    )
                })
            };
            let data = unhex(&f[5], n)?;
            if int(&f[4])? as usize != data.len() || data.len() > 64 {
                return fail(format!("line {n}: len does not match the data"));
            }
            let mut r = [0u8; CAN_WIDTH];
            r[..4].copy_from_slice(&int(&f[1])?.to_le_bytes());
            let bus = int(&f[2])?;
            let flags = int(&f[3])?;
            if bus > u16::MAX as u32 || flags > 255 {
                return fail(format!("line {n}: bus or flags out of range"));
            }
            r[4..6].copy_from_slice(&(bus as u16).to_le_bytes());
            r[6] = flags as u8;
            r[7] = data.len() as u8;
            r[8..8 + data.len()].copy_from_slice(&data);
            crate::writer::check_frame(&r)
                .map_err(|e| Fail(format!("line {n}: {e}"), Value::Null, 1))?;
            s.t.push(time_of(&f[0], n)?);
            s.v.extend(r);
        }
        (vec![crate::can_channel(name.unwrap_or(&stem))], vec![s])
    } else {
        if head.len() < 2 {
            return fail("expected a header with a time column and at least one channel column");
        }
        // "speed [km/h]" and "speed (km/h)" carry a unit.
        let (mut names, units): (Vec<String>, Vec<Option<String>>) =
            head[1..].iter().map(|h| split_unit(h)).unzip();
        if names.len() == 1 && (names[0].eq_ignore_ascii_case("value") || name.is_some()) {
            names[0] = name.unwrap_or(&stem).to_owned();
        } else if name.is_some() {
            return fail("--name applies only to files with one value column");
        }
        if names.iter().any(String::is_empty) {
            return fail("every column needs a name in the header");
        }
        let mut series: Vec<Series> = (0..names.len()).map(|_| Series::default()).collect();
        for (n, l) in lines {
            let f = fields(l);
            if f.len() != head.len() {
                return fail(format!("line {n}: expected {} fields", head.len()));
            }
            let t = time_of(&f[0], n)?;
            for (k, cell) in f[1..].iter().enumerate() {
                if cell.trim().is_empty() {
                    continue;
                }
                series[k].t.push(t);
                series[k].v.extend(number(cell, n)?.to_le_bytes());
            }
        }
        let cat = names
            .iter()
            .zip(&units)
            .map(|(n, u)| crate::numeric_channel(n, u.as_deref()))
            .collect();
        (cat, series)
    };
    let widths = widths(&catalog)?;
    let series: Vec<Series> = series
        .into_iter()
        .zip(&widths)
        .map(|(s, &w)| sort(s, w))
        .collect();
    let mut wr = writer(out, &catalog, None, tolerance)?;
    let n = write_all(&mut wr, &widths, &series)?;
    let code = done(ctx, wr, out, catalog.len(), n, overview)?;
    guard.keep();
    Ok(code)
}

/// Split a column header such as `speed [km/h]` or `speed (km/h)` into name and unit.
fn split_unit(h: &str) -> (String, Option<String>) {
    let h = h.trim();
    for (open, close) in [('[', ']'), ('(', ')')] {
        if let Some(body) = h.strip_suffix(close) {
            if let Some(at) = body.rfind(open) {
                let (name, unit) = (body[..at].trim(), body[at + 1..].trim());
                if !name.is_empty() && !unit.is_empty() {
                    return (name.to_owned(), Some(unit.to_owned()));
                }
            }
        }
    }
    (h.to_owned(), None)
}

/// Stable sort of a series by time (equal times keep their order).
fn sort(s: Series, width: usize) -> Series {
    if s.t.windows(2).all(|p| p[0] <= p[1]) {
        return s;
    }
    let mut idx: Vec<usize> = (0..s.t.len()).collect();
    idx.sort_by(|&a, &b| s.t[a].total_cmp(&s.t[b]));
    Series {
        t: idx.iter().map(|&i| s.t[i]).collect(),
        v: idx
            .iter()
            .flat_map(|&i| s.v[i * width..(i + 1) * width].iter().copied())
            .collect(),
    }
}

// ---- cut ----

/// Copy a time window (and optionally a subset of channels) into a new file, segment by segment.
pub fn cut<S: Source>(
    ctx: &Ctx,
    r: &Reader<S>,
    names: &[String],
    w: &Window,
    out: &Path,
    tolerance: Option<f64>,
    overview: bool,
) -> Res<i32> {
    let guard = super::Output::claim(out)?;
    let ids: Vec<usize> = if names.is_empty() {
        (0..r.channels().len()).collect()
    } else {
        names.iter().map(|n| channel(r, n)).collect::<Res<_>>()?
    };
    let (a, b) = window(r, w)?;
    let mut catalog: Vec<Value> = ids.iter().map(|&i| r.channels()[i].json.clone()).collect();
    place_first(
        &mut catalog,
        r.channels()[0].json.get("meta").cloned(),
        r.tolerance_percent(),
    );
    let widths = widths(&catalog)?;
    let mut wr = writer(out, &catalog, r.created(), tolerance)?;
    let mut total = 0u64;
    let first = r.segments().partition_point(|s| s.end < a);
    let last = r.segments().partition_point(|s| s.start <= b);
    for j in first..last {
        for (k, &id) in ids.iter().enumerate() {
            let mut s = Series::default();
            r.segment_pages(j, id, a, b, |p| {
                s.t.extend(p.times);
                s.v.extend(p.values);
                Ok(true)
            })?;
            total += s.t.len() as u64;
            push(&mut wr, k, widths[k], &s.t, &s.v)?;
        }
        wr.commit()?;
    }
    let code = done(ctx, wr, out, ids.len(), total, overview)?;
    guard.keep();
    Ok(code)
}

// ---- merge ----

/// Combine several files into one. Channels are matched by name; their samples are merged in time order, and at
/// equal times the earlier input comes first. The result carries the largest `tolerance_percent` of the inputs.
pub fn merge(
    ctx: &Ctx,
    inputs: &[String],
    out: &Path,
    tolerance: Option<f64>,
    overview: bool,
) -> Res<i32> {
    let guard = super::Output::claim(out)?;
    if inputs.len() < 2 {
        return fail("merge needs at least two input files");
    }
    let readers: Vec<_> = inputs.iter().map(|f| open(f)).collect::<Res<_>>()?;
    let mut catalog: Vec<Value> = vec![];
    let mut names: Vec<String> = vec![];
    // map[input][channel in input] = output channel
    let mut map: Vec<Vec<usize>> = vec![];
    for (i, r) in readers.iter().enumerate() {
        let mut m = vec![];
        for c in r.channels() {
            let k = match names.iter().position(|n| *n == c.name) {
                Some(k) => {
                    let prev = crate::parse_catalog(&catalog[k..k + 1])?.remove(0);
                    if prev.kind != c.kind {
                        return fail(format!(
                            "channel {:?} is numeric in one file and CAN in another ({})",
                            c.name, inputs[i]
                        ));
                    }
                    match (&prev.unit, &c.unit) {
                        (Some(u), Some(v)) if u != v => {
                            return fail(format!(
                                "channel {:?} has unit {u:?} in one file and {v:?} in {}",
                                c.name, inputs[i]
                            ));
                        }
                        // Keep a unit that only a later file names.
                        (None, Some(v)) => catalog[k]["unit"] = Value::String(v.clone()),
                        _ => {}
                    }
                    if !c.labels.is_empty() && !prev.labels.is_empty() && c.labels != prev.labels {
                        return fail(format!(
                            "channel {:?} has different enum labels in {}",
                            c.name, inputs[i]
                        ));
                    }
                    if prev.labels.is_empty() && !c.labels.is_empty() {
                        catalog[k]["enum"] = c.json["enum"].clone();
                    }
                    k
                }
                None => {
                    names.push(c.name.clone());
                    let mut j = c.json.clone();
                    j.as_object_mut().map(|o| o.remove("created"));
                    catalog.push(j);
                    names.len() - 1
                }
            };
            m.push(k);
        }
        map.push(m);
    }
    // File information: the first file's keys, then keys only later files have.
    let mut meta = serde_json::Map::new();
    for (i, r) in readers.iter().enumerate() {
        if let Some(Value::Object(m)) = r.channels().first().and_then(|c| c.json.get("meta")) {
            for (k, v) in m {
                match meta.get(k) {
                    None => {
                        meta.insert(k.clone(), v.clone());
                    }
                    Some(old) if old != v => eprintln!(
                        "warning: meta {k:?} differs in {}; keeping the earlier value",
                        inputs[i]
                    ),
                    _ => {}
                }
            }
        }
    }
    place_first(
        &mut catalog,
        (!meta.is_empty()).then_some(Value::Object(meta)),
        readers
            .iter()
            .filter_map(|r| r.tolerance_percent())
            .max_by(f64::total_cmp),
    );
    let created = readers
        .iter()
        .filter_map(|r| r.created())
        .fold(None, |a: Option<f64>, c| Some(a.map_or(c, |a| a.min(c))));
    let widths = widths(&catalog)?;
    let mut edges: Vec<f64> = readers
        .iter()
        .flat_map(|r| r.segments().iter().map(|s| s.end))
        .collect();
    edges.sort_unstable_by(f64::total_cmp);
    edges.dedup();
    let start = readers
        .iter()
        .filter_map(|r| r.span().map(|s| s.0))
        .fold(f64::INFINITY, f64::min);
    let mut wr = writer(out, &catalog, created, tolerance)?;
    let mut total = 0u64;
    let mut lo = start;
    for (e, &hi) in edges.iter().enumerate() {
        let final_chunk = e + 1 == edges.len();
        let mut chunk: Vec<Series> = (0..catalog.len()).map(|_| Series::default()).collect();
        for (i, r) in readers.iter().enumerate() {
            for (id, &k) in map[i].iter().enumerate() {
                let width = widths[k];
                let s = &mut chunk[k];
                r.pages(id, lo, hi, |p| {
                    for (n, &t) in p.times.iter().enumerate() {
                        if t < hi || final_chunk {
                            s.t.push(t);
                            s.v.extend(&p.values[n * width..(n + 1) * width]);
                        }
                    }
                    Ok(true)
                })?;
            }
        }
        for (k, s) in chunk.into_iter().enumerate() {
            let s = sort(s, widths[k]);
            total += s.t.len() as u64;
            push(&mut wr, k, widths[k], &s.t, &s.v)?;
        }
        wr.commit()?;
        lo = hi;
    }
    let code = done(ctx, wr, out, catalog.len(), total, overview)?;
    guard.keep();
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::tidy;
    use serde_json::json;

    #[test]
    fn tidy_keeps_what_the_format_lets_readers_use() {
        let mut c = vec![
            json!({"name": "a", "meta": {"rig": "b2", "run": 3, "": "x"}}),
            json!({"name": "b", "meta": {"x": "y"}, "text": false}),
            json!({"name": "c", "text": true, "enum": [[0, "x"]]}),
            json!({"name": "d", "kind": "can", "text": true}),
            json!({"name": "e", "text": true, "other": 1}),
        ];
        tidy(&mut c);
        assert_eq!(c[0], json!({"name": "a", "meta": {"rig": "b2"}}));
        assert_eq!(c[1], json!({"name": "b"}));
        assert_eq!(c[2], json!({"name": "c", "enum": [[0, "x"]]}));
        assert_eq!(c[3], json!({"name": "d", "kind": "can"}));
        assert_eq!(c[4], json!({"name": "e", "text": true, "other": 1}));
    }
}
