//! CSV and Parquet output.

use super::{channel, fail, window, Fail, Res, Window};
use crate::{CanFrame, Kind, Reader, Source, CAN_WIDTH};
use serde_json::{json, Value};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

fn io_fail(e: impl ToString) -> Fail {
    Fail(e.to_string(), Value::Null, 1)
}

/// Rows of CSV for the given channels. One numeric channel: time,value. Several: channel,time,value.
/// One CAN channel: time,id,bus,flags,len,data. Returns the number of rows.
pub fn csv_stream<S: Source>(
    r: &Reader<S>,
    ids: &[usize],
    a: f64,
    b: f64,
    out: &mut impl Write,
) -> Res<u64> {
    let can = r.channels()[ids[0]].kind == Kind::Can;
    let many = ids.len() > 1;
    let header = match (can, many) {
        (true, _) => "time,id,bus,flags,len,data",
        (false, true) => "channel,time,value",
        (false, false) => "time,value",
    };
    writeln!(out, "{header}")?;
    let mut rows = 0u64;
    if a > b {
        return Ok(0);
    }
    for &id in ids {
        let name = quote(&r.channels()[id].name);
        let mut err = None;
        r.pages(id, a, b, |p| {
            let mut s = String::with_capacity(p.times.len() * 32);
            for (k, t) in p.times.iter().enumerate() {
                if can {
                    let f = CanFrame::from_record(&p.values[k * CAN_WIDTH..(k + 1) * CAN_WIDTH]);
                    s += &format!(
                        "{t},{},{},{},{},{}\n",
                        f.id,
                        f.bus,
                        f.flags,
                        f.data.len(),
                        super::hexs(&f.data)
                    );
                } else {
                    let v = f64::from_le_bytes(p.values[k * 8..k * 8 + 8].try_into().unwrap());
                    if many {
                        s += &format!("{name},{t},{v}\n");
                    } else {
                        s += &format!("{t},{v}\n");
                    }
                }
            }
            rows += p.times.len() as u64;
            if let Err(e) = out.write_all(s.as_bytes()) {
                err = Some(e);
                return Ok(false);
            }
            Ok(true)
        })?;
        if let Some(e) = err {
            return Err(e.into());
        }
    }
    Ok(rows)
}

fn quote(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

pub fn write_csv<S: Source>(r: &Reader<S>, ids: &[usize], a: f64, b: f64, path: &Path) -> Res<u64> {
    let f = std::fs::File::create(path).map_err(io_fail)?;
    let mut w = io::BufWriter::new(f);
    let n = csv_stream(r, ids, a, b, &mut w)?;
    w.flush().map_err(io_fail)?;
    Ok(n)
}

pub(super) fn export<S: Source>(
    ctx: &super::Ctx,
    r: &Reader<S>,
    names: &[String],
    all: bool,
    format: Option<&str>,
    w: &Window,
    output: &Path,
) -> Res<i32> {
    let ids: Vec<usize> = if all {
        (0..r.channels().len())
            .filter(|&i| r.channels()[i].kind == Kind::Numeric)
            .collect()
    } else {
        names.iter().map(|n| channel(r, n)).collect::<Res<_>>()?
    };
    if ids.is_empty() {
        return fail(if all {
            "this file has no numeric channels; export a CAN channel with -c"
        } else {
            "name channels with -c, or use --all for every numeric channel"
        });
    }
    let cans = ids
        .iter()
        .filter(|&&i| r.channels()[i].kind == Kind::Can)
        .count();
    if cans > 0 && ids.len() > 1 {
        return fail("export a CAN channel on its own");
    }
    let ext = output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let format =
        match (format.map(str::to_lowercase), ext.as_str()) {
            (Some(f), _) => f,
            (None, "parquet" | "pq") => "parquet".into(),
            (None, "csv") => "csv".into(),
            (None, _) => return fail(
                "cannot tell the format from the output name; use .csv or .parquet, or --format",
            ),
        };
    if !matches!(format.as_str(), "csv" | "parquet") {
        return fail(format!("unknown format {format:?}; use csv or parquet"));
    }
    let (a, b) = window(r, w)?;
    let guard = super::Output::claim(output)?;
    let rows = if format == "csv" {
        write_csv(r, &ids, a, b, output)?
    } else {
        parquet(r, &ids, a, b, output)?
    };
    guard.keep();
    if ctx.json {
        super::emit(&json!({ "output": output, "format": format, "rows": rows }))?;
    } else {
        eprintln!("wrote {rows} rows to {}", output.display());
    }
    Ok(0)
}

/// Parquet with one row group per batch of pages. Numeric: [channel,] time, value. CAN: time, id, bus, flags, len, data.
fn parquet<S: Source>(r: &Reader<S>, ids: &[usize], a: f64, b: f64, path: &Path) -> Res<u64> {
    use parquet::data_type::{ByteArray, ByteArrayType, DoubleType, Int32Type};
    use parquet::file::properties::WriterProperties;
    use parquet::file::writer::SerializedFileWriter;
    let can = r.channels()[ids[0]].kind == Kind::Can;
    let many = ids.len() > 1;
    let schema = if can {
        "message can { required double time; required int32 id (INTEGER(32,false)); required int32 bus (INTEGER(16,false)); \
         required int32 flags (INTEGER(8,false)); required int32 len (INTEGER(8,false)); required binary data; }"
    } else if many {
        "message signals { required binary channel (STRING); required double time; required double value; }"
    } else {
        "message signal { required double time; required double value; }"
    };
    let schema = Arc::new(parquet::schema::parser::parse_message_type(schema).map_err(io_fail)?);
    let props = Arc::new(
        WriterProperties::builder()
            .set_compression(parquet::basic::Compression::SNAPPY)
            .set_key_value_metadata(Some(vec![parquet::file::metadata::KeyValue::new(
                "pltx.channels".into(),
                json!(ids
                    .iter()
                    .map(|&i| json!({"name": r.channels()[i].name, "unit": r.channels()[i].unit}))
                    .collect::<Vec<_>>())
                .to_string(),
            )]))
            .build(),
    );
    let file = std::fs::File::create(path).map_err(io_fail)?;
    let mut w = SerializedFileWriter::new(file, schema, props).map_err(io_fail)?;
    let mut rows = 0u64;
    const GROUP: usize = 1 << 20;
    // Buffered columns.
    let (mut names, mut ts, mut vs): (Vec<ByteArray>, Vec<f64>, Vec<f64>) =
        (vec![], vec![], vec![]);
    let (mut cid, mut bus, mut fl, mut len, mut data): (
        Vec<i32>,
        Vec<i32>,
        Vec<i32>,
        Vec<i32>,
        Vec<ByteArray>,
    ) = Default::default();
    let flush = |w: &mut SerializedFileWriter<std::fs::File>,
                 names: &mut Vec<ByteArray>,
                 ts: &mut Vec<f64>,
                 vs: &mut Vec<f64>,
                 cols: (
        &mut Vec<i32>,
        &mut Vec<i32>,
        &mut Vec<i32>,
        &mut Vec<i32>,
        &mut Vec<ByteArray>,
    )|
     -> parquet::errors::Result<()> {
        if ts.is_empty() {
            return Ok(());
        }
        let mut g = w.next_row_group()?;
        let mut k = 0;
        while let Some(mut c) = g.next_column()? {
            match (can, many, k) {
                (false, true, 0) => {
                    c.typed::<ByteArrayType>().write_batch(names, None, None)?;
                }
                (false, true, 1) | (false, false, 0) | (true, _, 0) => {
                    c.typed::<DoubleType>().write_batch(ts, None, None)?;
                }
                (false, _, _) => {
                    c.typed::<DoubleType>().write_batch(vs, None, None)?;
                }
                (true, _, 1) => {
                    c.typed::<Int32Type>().write_batch(cols.0, None, None)?;
                }
                (true, _, 2) => {
                    c.typed::<Int32Type>().write_batch(cols.1, None, None)?;
                }
                (true, _, 3) => {
                    c.typed::<Int32Type>().write_batch(cols.2, None, None)?;
                }
                (true, _, 4) => {
                    c.typed::<Int32Type>().write_batch(cols.3, None, None)?;
                }
                (true, _, _) => {
                    c.typed::<ByteArrayType>().write_batch(cols.4, None, None)?;
                }
            }
            c.close()?;
            k += 1;
        }
        g.close()?;
        names.clear();
        ts.clear();
        vs.clear();
        cols.0.clear();
        cols.1.clear();
        cols.2.clear();
        cols.3.clear();
        cols.4.clear();
        Ok(())
    };
    if a <= b {
        for &id in ids {
            let name = ByteArray::from(r.channels()[id].name.as_str());
            let mut err = None;
            r.pages(id, a, b, |p| {
                for (k, t) in p.times.iter().enumerate() {
                    ts.push(*t);
                    if can {
                        let f =
                            CanFrame::from_record(&p.values[k * CAN_WIDTH..(k + 1) * CAN_WIDTH]);
                        cid.push(f.id as i32);
                        bus.push(f.bus as i32);
                        fl.push(f.flags as i32);
                        len.push(f.data.len() as i32);
                        data.push(ByteArray::from(f.data));
                    } else {
                        vs.push(f64::from_le_bytes(
                            p.values[k * 8..k * 8 + 8].try_into().unwrap(),
                        ));
                        if many {
                            names.push(name.clone());
                        }
                    }
                }
                rows += p.times.len() as u64;
                if ts.len() >= GROUP {
                    if let Err(e) = flush(
                        &mut w,
                        &mut names,
                        &mut ts,
                        &mut vs,
                        (&mut cid, &mut bus, &mut fl, &mut len, &mut data),
                    ) {
                        err = Some(e);
                        return Ok(false);
                    }
                }
                Ok(true)
            })?;
            if let Some(e) = err {
                return Err(io_fail(e));
            }
        }
    }
    flush(
        &mut w,
        &mut names,
        &mut ts,
        &mut vs,
        (&mut cid, &mut bus, &mut fl, &mut len, &mut data),
    )
    .map_err(io_fail)?;
    w.close().map_err(io_fail)?;
    Ok(rows)
}
