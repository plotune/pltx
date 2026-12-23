//! The `pltx` command.

mod change;
mod edit;
mod export;
mod notes;
mod time;

use crate::remote::open_any;
use crate::{Kind, Options, Reader, Source};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

const LINKS: &str =
    "Open in Bridge Web: https://bridge.plotune.net · Docs: https://www.plotune.net/docs";
/// Most samples `read --json` returns.
const JSON_LIMIT: usize = 2000;
/// A remote overview scan larger than this needs --scan.
const SCAN_LIMIT: u64 = 16 << 20;

#[derive(Parser)]
#[command(
    name = "pltx",
    version,
    about = "Read, write, check and finalize PLTX recordings. Files to read can be paths, http(s):// URLs or s3://bucket/key."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    /// Print results as JSON on stdout.
    #[arg(long, global = true)]
    json: bool,
    /// Leave out the links line of `info`.
    #[arg(long, short, global = true)]
    quiet: bool,
    /// Print the number of requests and bytes used for a remote file on stderr.
    #[arg(long, global = true)]
    traffic: bool,
}

#[derive(clap::Args, Clone)]
struct Window {
    /// Start: seconds from the start of the recording, or an ISO 8601 date (inclusive).
    #[arg(long, allow_hyphen_values = true)]
    from: Option<String>,
    /// End: seconds from the start of the recording, or an ISO 8601 date (inclusive).
    #[arg(long, allow_hyphen_values = true)]
    to: Option<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Channels, units, time span and structure.
    Info {
        file: String,
        /// Also count the samples of every channel.
        #[arg(long)]
        counts: bool,
    },
    /// Raw samples of one channel, as CSV (no limit) or JSON (at most 2,000 samples).
    Read {
        file: String,
        #[arg(short, long)]
        channel: String,
        #[command(flatten)]
        window: Window,
        /// Write CSV to this file instead of stdout.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// First, minimum, maximum and last value per time bin. For display and search only: compute means from raw data.
    Overview {
        file: String,
        #[arg(short, long)]
        channel: String,
        #[arg(long, default_value_t = 1024)]
        bins: usize,
        #[command(flatten)]
        window: Window,
        /// Allow reading the raw data of a large remote file when it has no matching overview index.
        #[arg(long)]
        scan: bool,
    },
    /// Count, minimum, maximum and mean of numeric channels, from raw samples. Without -c: every numeric channel except text
    /// channels.
    Stats {
        file: String,
        #[arg(short, long)]
        channel: Vec<String>,
        #[command(flatten)]
        window: Window,
    },
    /// Statistics of two recordings side by side, per channel name, with the difference of the means. --from and --to
    /// count from each file's own start. Without -c: every numeric channel of either file, except text channels.
    ///
    /// `change` names what changed most and by how much, less what independent noise explains: mean, min, max or spread
    /// in percent of the larger standard deviation, samples per second, non-finite values, or the value of a constant
    /// channel. It says how unusual a change is for the channel, not how serious. Another frequency, a shift in time, or
    /// a shift that is small against the signal's own swing does not show; slow drift can show without a fault.
    ///
    /// Numbers have 6 significant digits; `stats --json` has all of them.
    Compare {
        a: String,
        b: String,
        #[arg(short, long)]
        channel: Vec<String>,
        #[command(flatten)]
        window: Window,
        /// Show only channels that changed by at least this many percent (10 without a number), largest change first.
        /// 0 shows every difference in the numbers of the table. Write the number after `=`.
        #[arg(long, value_name = "PERCENT", num_args = 0..=1, require_equals = true, default_missing_value = "10", value_parser = percent)]
        changed: Option<f64>,
    },
    /// Write channels to CSV or Parquet.
    Export {
        file: String,
        #[arg(short, long)]
        channel: Vec<String>,
        /// Export every numeric channel.
        #[arg(long, conflicts_with = "channel")]
        all: bool,
        /// csv or parquet. Default: taken from the output file name.
        #[arg(long)]
        format: Option<String>,
        #[command(flatten)]
        window: Window,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Check every checksum, pointer and time order. Exit code 1 when the file has problems.
    Verify { file: String },
    /// Drop an incomplete tail, add the root index and an overview for plotting. Local files only; never on a file
    /// still being written.
    Finalize {
        file: PathBuf,
        /// Report what would change without writing.
        #[arg(long)]
        dry_run: bool,
        /// Overview bins per channel: 1024, 4096 or 16384. Repeat for several levels.
        #[arg(long, default_values_t = [1024])]
        bins: Vec<usize>,
        /// Add no overview.
        #[arg(long, conflicts_with = "bins")]
        no_overview: bool,
        /// Drop the tail even when it holds intact commits the reader cannot use (a damaged file).
        #[arg(long)]
        force: bool,
    },
    /// Make a PLTX file from CSV: `time,value`, `channel,time,value[,unit]`, `time,id,bus,flags,len,data` (CAN) or a
    /// wide table with a time column and one column per channel. Times are seconds or ISO 8601 dates. Column headers
    /// such as `speed [km/h]` or `speed (km/h)` give the unit.
    Import {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Channel name for a file with a single value column or CAN frames (default: the file name).
        #[arg(long)]
        name: Option<String>,
        /// Add no overview.
        #[arg(long)]
        no_overview: bool,
    },
    /// Copy a time window, and optionally some channels, into a new file.
    Cut {
        file: String,
        /// Channels to keep (default: all).
        #[arg(short, long)]
        channel: Vec<String>,
        #[command(flatten)]
        window: Window,
        #[arg(short, long)]
        output: PathBuf,
        /// Add no overview.
        #[arg(long)]
        no_overview: bool,
    },
    /// List, add, edit or remove the notes of a recording (its text channel). Changes go to a new file (-o) or replace
    /// the file (--in-place).
    Notes {
        #[command(subcommand)]
        action: notes::NotesCmd,
    },
    /// Combine files into one. Channels with the same name are joined in time order.
    Merge {
        #[arg(required = true, num_args = 2..)]
        files: Vec<String>,
        #[arg(short, long)]
        output: PathBuf,
        /// Add no overview.
        #[arg(long)]
        no_overview: bool,
    },
}

/// An error with optional extra JSON fields.
struct Fail(String, Value, i32);

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        // A closed pipe (`pltx read ... | head`) is the reader's choice, not an error: stop quietly.
        if e.kind() == io::ErrorKind::BrokenPipe {
            return Fail(String::new(), Value::Null, 0);
        }
        Fail(e.to_string(), Value::Null, 1)
    }
}

type Res<T> = Result<T, Fail>;

fn fail<T>(msg: impl Into<String>) -> Res<T> {
    Err(Fail(msg.into(), Value::Null, 1))
}

/// A new output file, removed again unless the command succeeds. An existing file is never replaced.
struct Output {
    path: PathBuf,
    keep: bool,
}

impl Output {
    fn claim(path: &std::path::Path) -> Res<Self> {
        if path.to_string_lossy().contains("://") {
            return fail("the output must be a local file");
        }
        match std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(_) => Ok(Self {
                path: path.to_owned(),
                keep: false,
            }),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => fail(format!(
                "{} already exists; choose another name or remove it first",
                path.display()
            )),
            Err(e) => fail(format!("{}: {e}", path.display())),
        }
    }

    fn keep(mut self) {
        self.keep = true;
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

struct Ctx {
    json: bool,
    quiet: bool,
}

/// Run the command with these arguments (the first is the program name). Returns the exit code.
pub fn run(args: Vec<OsString>) -> i32 {
    let args_json = args.iter().skip(1).any(|a| a == "--json");
    let cli = match Cli::try_parse_from(args) {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            if !e.use_stderr() {
                return 0;
            }
            // Usage errors keep the --json promise: one JSON object on stdout.
            if args_json {
                let text = e.to_string();
                let head = text.split("\n\n").next().unwrap_or("");
                let msg = head
                    .trim_start_matches("error: ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let _ = writeln!(io::stdout(), "{}", json!({ "error": { "message": msg } }));
            }
            return 2;
        }
    };
    let ctx = Ctx {
        json: cli.json,
        quiet: cli.quiet,
    };
    let traffic = std::cell::Cell::new(None);
    let result = dispatch(&cli.cmd, &ctx, &traffic);
    if cli.traffic {
        if let Some(t) = traffic.get() {
            let t: crate::Traffic = t;
            eprintln!("traffic: {} requests, {} bytes", t.requests, t.bytes);
        }
    }
    match result {
        Ok(code) => code,
        Err(Fail(msg, _, 0)) if msg.is_empty() => 0,
        Err(Fail(msg, extra, code)) => {
            if ctx.json {
                let mut e = json!({ "message": msg });
                if let Value::Object(m) = extra {
                    e.as_object_mut().unwrap().extend(m);
                }
                let _ = writeln!(io::stdout(), "{}", json!({ "error": e }));
            }
            eprintln!("error: {msg}");
            code
        }
    }
}

fn open(file: &str) -> Res<Reader<Box<dyn Source>>> {
    let src = open_any(file)?;
    let warn = |m: &str| eprintln!("warning: {m}");
    Ok(Reader::open_with(
        src,
        &Options {
            warn: &warn,
            ..Default::default()
        },
    )?)
}

fn dispatch(cmd: &Cmd, ctx: &Ctx, traffic: &std::cell::Cell<Option<crate::Traffic>>) -> Res<i32> {
    match cmd {
        Cmd::Finalize {
            file,
            dry_run,
            bins,
            no_overview,
            force,
        } => {
            let bins = if *no_overview { vec![] } else { bins.clone() };
            return finalize(ctx, file, *dry_run, bins, *force);
        }
        Cmd::Import {
            input,
            output,
            name,
            no_overview,
        } => return edit::import(ctx, input, name.as_deref(), output, !no_overview),
        Cmd::Merge {
            files,
            output,
            no_overview,
        } => return edit::merge(ctx, files, output, !no_overview),
        Cmd::Notes { action } => return notes::run(ctx, action),
        Cmd::Compare {
            a,
            b,
            channel,
            window,
            changed,
        } => {
            let ra = open(a)?;
            let rb = open(b)?;
            let out = compare(ctx, [(a, &ra), (b, &rb)], channel, window, *changed);
            traffic.set(add_traffic(ra.traffic(), rb.traffic()));
            return out;
        }
        _ => {}
    }
    if let Cmd::Verify { file } = cmd {
        let src = open_any(file)?;
        let src: &dyn Source = &src;
        let rep = crate::verify(Shared(src));
        traffic.set(src.traffic());
        return verify(ctx, &rep);
    }
    let file = match cmd {
        Cmd::Info { file, .. }
        | Cmd::Read { file, .. }
        | Cmd::Overview { file, .. }
        | Cmd::Stats { file, .. }
        | Cmd::Export { file, .. }
        | Cmd::Cut { file, .. } => file,
        _ => unreachable!(),
    };
    let r = open(file)?;
    let out = match cmd {
        Cmd::Info { counts, .. } => info(ctx, &r, file, *counts),
        Cmd::Read {
            channel,
            window,
            output,
            ..
        } => read(ctx, &r, channel, window, output.as_ref()),
        Cmd::Overview {
            channel,
            bins,
            window,
            scan,
            ..
        } => overview(ctx, &r, channel, *bins, window, *scan),
        Cmd::Stats {
            channel, window, ..
        } => stats(ctx, &r, channel, window),
        Cmd::Export {
            channel,
            all,
            format,
            window,
            output,
            ..
        } => export::export(ctx, &r, channel, *all, format.as_deref(), window, output),
        Cmd::Cut {
            channel,
            window,
            output,
            no_overview,
            ..
        } => edit::cut(ctx, &r, channel, window, output, !no_overview),
        _ => unreachable!(),
    };
    traffic.set(r.traffic());
    out
}

/// A borrowed source, so traffic can be read after `verify` consumed its reader.
struct Shared<'a>(&'a dyn Source);
impl Source for Shared<'_> {
    fn len(&self) -> u64 {
        self.0.len()
    }
    fn read_at(&self, at: u64, n: usize) -> io::Result<Vec<u8>> {
        self.0.read_at(at, n)
    }
    fn is_remote(&self) -> bool {
        self.0.is_remote()
    }
}

fn emit(v: &Value) -> Res<i32> {
    writeln!(io::stdout(), "{v}")?;
    Ok(0)
}

fn num(x: f64) -> Value {
    if x.is_finite() {
        json!(x)
    } else {
        Value::Null
    }
}

/// Find a channel by exact name, then case-insensitively, else fail with the closest names.
fn channel<S: Source>(r: &Reader<S>, name: &str) -> Res<usize> {
    if let Some(i) = r.find(name) {
        return Ok(i);
    }
    let lower = name.to_lowercase();
    let same: Vec<usize> = (0..r.channels().len())
        .filter(|&i| r.channels()[i].name.to_lowercase() == lower)
        .collect();
    if same.len() == 1 {
        return Ok(same[0]);
    }
    let mut scored: Vec<(usize, &str)> = r
        .channels()
        .iter()
        .map(|c| {
            let l = c.name.to_lowercase();
            let d = if l.contains(&lower) || lower.contains(&l) {
                0
            } else {
                1 + distance(&l, &lower)
            };
            (d, c.name.as_str())
        })
        .collect();
    scored.sort();
    let near: Vec<&str> = scored.iter().take(5).map(|x| x.1).collect();
    let msg = if near.is_empty() {
        format!("no channel named {name:?}; the file has no channels")
    } else {
        format!("no channel named {name:?}; closest: {}", near.join(", "))
    };
    Err(Fail(msg, json!({ "suggestions": near }), 1))
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + (ca != *cb) as usize).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// The absolute window of a request, clamped to nothing: an empty file gives (0, -1).
fn window<S: Source>(r: &Reader<S>, w: &Window) -> Res<(f64, f64)> {
    let Some((lo, hi)) = r.span() else {
        return Ok((0.0, -1.0));
    };
    let unix = time::looks_unix(lo);
    let a = match &w.from {
        Some(s) => {
            time::parse(s, lo, unix).map_err(|e| Fail(format!("--from: {e}"), Value::Null, 1))?
        }
        None => lo,
    };
    let b = match &w.to {
        Some(s) => {
            time::parse(s, lo, unix).map_err(|e| Fail(format!("--to: {e}"), Value::Null, 1))?
        }
        None => hi,
    };
    if a > b {
        return fail(match (&w.from, &w.to) {
            (Some(_), None) => "--from is after the end of the recording",
            (None, Some(_)) => "--to is before the start of the recording",
            _ => "--from is after --to",
        });
    }
    Ok((a.max(r.floor()), b))
}

fn info<S: Source>(ctx: &Ctx, r: &Reader<S>, file: &str, counts: bool) -> Res<i32> {
    let span = r.span();
    let levels = r.overview_levels()?;
    let samples: Vec<Option<u64>> = (0..r.channels().len())
        .map(|i| match (counts, span) {
            (true, Some((a, b))) => r.count(i, a, b).map(Some),
            (true, None) => Ok(Some(0)),
            _ => Ok(None),
        })
        .collect::<io::Result<_>>()?;
    let shown = if file.contains("://") {
        crate::remote::display_url(file)
    } else {
        file.to_owned()
    };
    if ctx.json {
        let channels: Vec<Value> = r
            .channels()
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut o = json!({
                    "id": i, "name": c.name, "kind": if c.kind == Kind::Can { "can" } else { "numeric" },
                    "unit": c.unit, "description": c.description, "source": c.source,
                });
                if c.is_text() {
                    o["text"] = json!(true);
                }
                if !c.labels.is_empty() {
                    o["enum"] = json!(c.labels.iter().map(|(v, s)| json!([num(*v), s])).collect::<Vec<_>>());
                }
                if let Some(n) = samples[i] {
                    o["samples"] = json!(n);
                }
                o
            })
            .collect();
        return emit(&json!({
            "file": shown,
            "size": r.source().len(),
            "revision": 3,
            "finalized": r.is_finalized(),
            "ignored_tail_bytes": r.ignored_tail(),
            "start": span.map(|s| num(s.0)),
            "end": span.map(|s| num(s.1)),
            "duration": span.map(|s| num(s.1 - s.0)),
            "start_iso": span.filter(|s| time::looks_unix(s.0)).map(|s| time::iso(s.0)),
            "created": r.created(),
            "meta": r.meta().into_iter().map(|(k, v)| (k, Value::String(v))).collect::<serde_json::Map<String, Value>>(),
            "segments": r.segments().len(),
            "directory_copy": r.has_directory_copy(),
            "overview_levels": levels.iter().map(|l| json!({"channel": l.channel, "bins": l.bins})).collect::<Vec<_>>(),
            "channels": channels,
        }));
    }
    let mut o = String::new();
    let n = r.source().len();
    let size = if n >= 1_000_000 {
        format!("{:.1} MB", n as f64 / 1e6)
    } else {
        format!("{n} bytes")
    };
    o += &format!("file      {shown} ({size})\n");
    let mut state = vec![if r.is_finalized() {
        "finalized"
    } else {
        "not finalized"
    }
    .to_string()];
    if r.has_directory_copy() {
        state.push("directory copy".into());
    }
    if !levels.is_empty() {
        state.push(format!("{} overview levels", levels.len()));
    }
    if r.ignored_tail() > 0 {
        state.push(format!(
            "{} bytes of incomplete tail ignored",
            r.ignored_tail()
        ));
    }
    o += &format!("revision  3, {}\n", state.join(", "));
    match span {
        Some((a, b)) => {
            let at = |x: f64| {
                if time::looks_unix(a) {
                    format!("{x} ({})", time::iso(x))
                } else {
                    format!("{x}")
                }
            };
            o += &format!(
                "start     {}\nend       {}\nduration  {:.3} s\n",
                at(a),
                at(b),
                b - a
            );
        }
        None => o += "span      no data yet\n",
    }
    let meta = r.meta();
    if !meta.is_empty() {
        o += "meta\n";
        let rows: Vec<Vec<String>> = meta
            .into_iter()
            .map(|(k, v)| vec![k, v.replace('\n', "\\n")])
            .collect();
        o += &table(&rows, "  ");
    }
    o += &format!(
        "segments  {}\nchannels  {}\n",
        r.segments().len(),
        r.channels().len()
    );
    let mut rows = vec![vec![
        "id".to_string(),
        "name".into(),
        "kind".into(),
        "unit".into(),
    ]];
    if counts {
        rows[0].push("samples".into());
    }
    rows[0].push("description".into());
    for (i, c) in r.channels().iter().enumerate() {
        let mut row = vec![
            i.to_string(),
            c.name.clone(),
            if c.kind == Kind::Can {
                "can"
            } else if c.is_text() {
                "text"
            } else {
                "numeric"
            }
            .into(),
            c.unit.clone().unwrap_or_default(),
        ];
        if let Some(n) = samples[i] {
            row.push(n.to_string());
        }
        row.push(c.description.clone().unwrap_or_default());
        rows.push(row);
    }
    o += &table(&rows, "  ");
    if !ctx.quiet {
        o += LINKS;
        o += "\n";
    }
    print!("{o}");
    Ok(0)
}

fn table(rows: &[Vec<String>], indent: &str) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..cols)
        .map(|c| {
            rows.iter()
                .map(|r| r.get(c).map_or(0, |s| s.chars().count()))
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut o = String::new();
    for r in rows {
        let cells: Vec<String> = r
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{s:<w$}", w = widths[i]))
            .collect();
        o += indent;
        o += cells.join("  ").trim_end();
        o += "\n";
    }
    o
}

pub(crate) fn hexs(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn read<S: Source>(
    ctx: &Ctx,
    r: &Reader<S>,
    name: &str,
    w: &Window,
    output: Option<&PathBuf>,
) -> Res<i32> {
    let id = channel(r, name)?;
    let (a, b) = window(r, w)?;
    let c = &r.channels()[id];
    let can = c.kind == Kind::Can;
    if let Some(path) = output {
        let guard = Output::claim(path)?;
        let rows = export::write_csv(r, &[id], a, b, path)?;
        guard.keep();
        if ctx.json {
            return emit(&json!({"channel": c.name, "output": path, "rows": rows}));
        }
        eprintln!("wrote {rows} rows to {}", path.display());
        return Ok(0);
    }
    if !ctx.json {
        let out = io::stdout();
        let mut out = io::BufWriter::new(out.lock());
        export::csv_stream(r, &[id], a, b, &mut out)?;
        out.flush()?;
        return Ok(0);
    }
    let mut samples = vec![];
    let mut more = false;
    if a <= b {
        r.pages(id, a, b, |p| {
            for (k, t) in p.times.iter().enumerate() {
                if samples.len() == JSON_LIMIT {
                    more = true;
                    return Ok(false);
                }
                samples.push(if can {
                    let f = crate::CanFrame::from_record(&p.values[k * 72..(k + 1) * 72]);
                    json!({"t": t, "id": f.id, "bus": f.bus, "flags": f.flags, "data": hexs(&f.data)})
                } else {
                    let v = f64::from_le_bytes(p.values[k * 8..k * 8 + 8].try_into().unwrap());
                    json!([t, num(v)])
                });
            }
            Ok(true)
        })?;
    }
    let total = if more {
        r.count(id, a, b)?
    } else {
        samples.len() as u64
    };
    emit(&json!({
        "channel": c.name,
        "kind": if can { "can" } else { "numeric" },
        "unit": c.unit,
        "from": num(a),
        "to": num(b),
        "count": samples.len(),
        "total": total,
        "truncated": more,
        "samples": samples,
    }))
}

fn overview<S: Source>(
    ctx: &Ctx,
    r: &Reader<S>,
    name: &str,
    bins: usize,
    w: &Window,
    scan: bool,
) -> Res<i32> {
    let id = channel(r, name)?;
    let (a, b) = window(r, w)?;
    if r.channels()[id].kind != Kind::Numeric {
        return fail("overview needs a numeric channel");
    }
    let mut ov = crate::overview(r, id, a, b, bins, false)?;
    if ov.is_none() {
        if r.source().is_remote() && !scan {
            let bytes = r.page_bytes(id, a, b)?;
            if bytes > SCAN_LIMIT {
                return Err(Fail(
                    format!(
                        "the file has no matching overview index; building one means reading about {:.1} MB of raw data. Pass --scan to do it",
                        bytes as f64 / 1e6
                    ),
                    json!({ "estimated_bytes": bytes, "needs": "--scan" }),
                    2,
                ));
            }
        }
        ov = crate::overview(r, id, a, b, bins, true)?;
    }
    let ov = ov.expect("scan always answers");
    let source = match ov.source {
        crate::OverviewSource::Index => "index",
        crate::OverviewSource::Scan => "scan",
    };
    if ctx.json {
        return emit(&json!({
            "channel": r.channels()[id].name,
            "source": source,
            "from": num(a), "to": num(b), "bins": bins,
            "rows": ov.bins.iter().map(|x| json!([num(x.start), num(x.end), num(x.first), num(x.min), num(x.max), num(x.last)])).collect::<Vec<_>>(),
            "columns": ["start", "end", "first", "min", "max", "last"],
        }));
    }
    eprintln!("source: {source}");
    let mut o = String::from("start,end,first,min,max,last\n");
    for x in &ov.bins {
        o += &format!(
            "{},{},{},{},{},{}\n",
            x.start, x.end, x.first, x.min, x.max, x.last
        );
    }
    print!("{o}");
    Ok(0)
}

/// Numeric channels to summarise: the named ones, or every numeric channel that is not text.
fn numeric_ids<S: Source>(r: &Reader<S>, names: &[String]) -> Res<Vec<usize>> {
    if names.is_empty() {
        return Ok((0..r.channels().len())
            .filter(|&i| r.channels()[i].kind == Kind::Numeric && !r.channels()[i].is_text())
            .collect());
    }
    names
        .iter()
        .map(|n| {
            let id = channel(r, n)?;
            if r.channels()[id].kind != Kind::Numeric {
                return fail(format!(
                    "{n:?} is a CAN channel; statistics need numeric channels"
                ));
            }
            Ok(id)
        })
        .collect()
}

fn channel_stats<S: Source>(r: &Reader<S>, id: usize, a: f64, b: f64) -> Res<crate::Stats> {
    Ok(if a <= b {
        crate::stats(r, id, a, b)?
    } else {
        crate::Stats {
            count: 0,
            non_finite: 0,
            min: None,
            max: None,
            mean: None,
        }
    })
}

fn stats_json(s: &crate::Stats) -> Value {
    json!({
        "count": s.count, "non_finite": s.non_finite,
        "min": s.min.map(num), "max": s.max.map(num), "mean": s.mean.map(num),
    })
}

fn stats<S: Source>(ctx: &Ctx, r: &Reader<S>, names: &[String], w: &Window) -> Res<i32> {
    let (a, b) = window(r, w)?;
    let mut list = vec![];
    for id in numeric_ids(r, names)? {
        let c = &r.channels()[id];
        list.push((c.name.clone(), c.unit.clone(), channel_stats(r, id, a, b)?));
    }
    if ctx.json {
        return emit(&json!({
            "from": num(a), "to": num(b),
            "channels": list.iter().map(|(n, u, s)| {
                let mut o = stats_json(s);
                o["name"] = json!(n);
                o["unit"] = json!(u);
                o
            }).collect::<Vec<_>>(),
        }));
    }
    let mut rows = vec![vec![
        "name".to_string(),
        "unit".into(),
        "count".into(),
        "min".into(),
        "max".into(),
        "mean".into(),
    ]];
    for (n, u, s) in &list {
        rows.push(vec![
            n.clone(),
            u.clone().unwrap_or_default(),
            s.count.to_string(),
            short(s.min),
            short(s.max),
            short(s.mean),
        ]);
    }
    print!("{}", table(&rows, ""));
    Ok(0)
}

fn add_traffic(a: Option<crate::Traffic>, b: Option<crate::Traffic>) -> Option<crate::Traffic> {
    match (a, b) {
        (Some(x), Some(y)) => Some(crate::Traffic {
            requests: x.requests + y.requests,
            bytes: x.bytes + y.bytes,
        }),
        (x, y) => x.or(y),
    }
}

type Opened<'a> = (&'a String, &'a Reader<Box<dyn Source>>);

fn percent(s: &str) -> Result<f64, String> {
    match s.trim_end_matches('%').parse::<f64>() {
        Ok(p) if p >= 0.0 && p.is_finite() => Ok(p),
        _ => Err("expected a percentage of 0 or more".into()),
    }
}

/// `x` with 6 significant digits, and at least two decimals so that large values keep their differences. Whole
/// numbers stay exact.
fn round6(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() || x.fract() == 0.0 {
        return x;
    }
    // Printing and parsing back rounds correctly without overflow at either end.
    let s = if x.abs() >= 1000.0 {
        format!("{x:.2}")
    } else {
        format!("{x:.5e}")
    };
    s.parse().unwrap_or(x)
}

/// `round6` as text, in scientific notation where plain notation would be long.
fn short(x: Option<f64>) -> String {
    let Some(v) = x.map(round6) else {
        return "-".into();
    };
    let plain = format!("{v}");
    if plain.len() <= 17 && (v == 0.0 || v.abs() >= 1e-4) {
        plain
    } else {
        format!("{v:e}")
    }
}

fn compare(
    ctx: &Ctx,
    files: [Opened; 2],
    names: &[String],
    w: &Window,
    changed: Option<f64>,
) -> Res<i32> {
    // (change in percent, change of the mean relative to its size, json, table row)
    let mut entries: Vec<(f64, f64, Value, Vec<String>)> = vec![];
    let mut hidden = 0usize;
    let mut without_samples = 0usize;
    // Channel names to compare, in the order of the first file, then names only the second file has.
    let mut order: Vec<String> = vec![];
    if names.is_empty() {
        for (_, r) in files {
            for id in numeric_ids(r, &[])? {
                let n = &r.channels()[id].name;
                if !order.contains(n) {
                    order.push(n.clone());
                }
            }
        }
    } else {
        order = names.to_vec();
    }
    let mut ranges = vec![];
    for (f, r) in files {
        let shown = if f.contains("://") {
            crate::remote::display_url(f)
        } else {
            f.clone()
        };
        ranges.push(window(r, w).map_err(|e| Fail(format!("{shown}: {}", e.0), e.1, e.2))?);
    }
    let mut secs = [0.0; 2];
    for (k, (_, r)) in files.iter().enumerate() {
        if let Some((lo, hi)) = r.span() {
            secs[k] = ranges[k].1.min(hi) - ranges[k].0.max(lo);
        }
    }
    let mut only: [Vec<String>; 2] = [vec![], vec![]];
    let mut rows = vec![vec![
        "name".to_string(),
        "unit".into(),
        "count a".into(),
        "count b".into(),
        "min a".into(),
        "min b".into(),
        "max a".into(),
        "max b".into(),
        "mean a".into(),
        "mean b".into(),
        "std a".into(),
        "std b".into(),
        "mean b-a".into(),
        "change".into(),
    ]];
    for n in &order {
        let ids: Vec<Option<usize>> = files
            .iter()
            .map(|(_, r)| {
                if names.is_empty() {
                    r.find(n).filter(|&i| {
                        r.channels()[i].kind == Kind::Numeric && !r.channels()[i].is_text()
                    })
                } else {
                    channel(r, n).ok()
                }
            })
            .collect();
        let (ia, ib) = match (ids[0], ids[1]) {
            (Some(x), Some(y)) => (x, y),
            (None, None) => {
                // An explicit name missing from both files: report it like the other commands do.
                channel(files[0].1, n)?;
                return fail(format!("no channel named {n:?} in either file"));
            }
            (x, _) => {
                only[if x.is_some() { 0 } else { 1 }].push(n.clone());
                continue;
            }
        };
        let mut st = vec![];
        let mut units = vec![];
        for (k, ((_, r), id)) in files.iter().zip([ia, ib]).enumerate() {
            if r.channels()[id].kind != Kind::Numeric {
                return fail(format!(
                    "{n:?} is a CAN channel; statistics need numeric channels"
                ));
            }
            // A file without data has no window; reading an empty range gives empty statistics.
            let (from, to) = ranges[k];
            let (stats, std) = crate::analysis::stats_std(r, id, from, to.max(from))?;
            st.push(change::Side {
                stats,
                std,
                secs: secs[k],
            });
            units.push(r.channels()[id].unit.clone());
        }
        let diff = match (st[0].stats.mean, st[1].stats.mean) {
            (Some(x), Some(y)) => Some(y - x),
            _ => None,
        };
        let mut change = change::change(&st[0], &st[1]);
        if units[0] != units[1] && change.percent == 0.0 {
            change.what = "unit";
        }
        if let Some(least) = changed {
            if st[0].stats.count + st[1].stats.count == 0 {
                without_samples += 1;
                continue;
            }
            if units[0] == units[1] && (!change.any || change.percent < least) {
                hidden += 1;
                continue;
            }
        }
        let std = |s: &change::Side| s.stats.mean.map(|_| s.std);
        let side = |x: &change::Side| {
            let s = &x.stats;
            json!({
                "count": s.count, "non_finite": s.non_finite,
                "min": s.min.map(round6), "max": s.max.map(round6), "mean": s.mean.map(round6),
                "std": std(x).map(|v| num(round6(v))),
            })
        };
        let mut o = json!({
            "name": n, "unit": units[0], "a": side(&st[0]), "b": side(&st[1]),
            "mean_diff": diff.map(|d| num(round6(d))), "changed": Some(change.what).filter(|w| !w.is_empty() && (change.percent > 0.0 || *w == "unit")),
            "change_percent": num(round6(change.percent)),
        });
        let unit = if units[0] != units[1] {
            o["unit_b"] = json!(units[1]);
            format!(
                "{} | {}",
                units[0].clone().unwrap_or_default(),
                units[1].clone().unwrap_or_default()
            )
        } else {
            units[0].clone().unwrap_or_default()
        };
        let count = |s: &change::Side| match (s.stats.count, s.stats.non_finite) {
            (all, 0) => all.to_string(),
            (all, n) => format!("{all} ({n} non-finite)"),
        };
        let row = vec![
            n.clone(),
            unit,
            count(&st[0]),
            count(&st[1]),
            short(st[0].stats.min),
            short(st[1].stats.min),
            short(st[0].stats.max),
            short(st[1].stats.max),
            short(st[0].stats.mean),
            short(st[1].stats.mean),
            short(std(&st[0])),
            short(std(&st[1])),
            short(diff),
            match (change.what, change.percent) {
                ("unit", _) => "unit".into(),
                (_, 0.0) => "-".into(),
                (what, p) if p.is_infinite() => what.into(),
                (what, p) if p < 1.0 => format!("{what} <1%"),
                (what, p) => format!("{what} {p:.0}%"),
            },
        ];
        let level = |s: &change::Side| s.stats.mean.unwrap_or(0.0).abs();
        let relative = diff.map_or(0.0, |d| d.abs() / level(&st[0]).max(level(&st[1])));
        entries.push((change.percent, relative, o, row));
    }
    if changed.is_some() {
        // Stable: equal changes keep the order of the file.
        entries.sort_by(|x, y| (y.0.total_cmp(&x.0)).then(y.1.total_cmp(&x.1)));
    }
    let mut rows_json = vec![];
    for (_, _, o, row) in entries {
        rows_json.push(o);
        rows.push(row);
    }
    let duration = |r: &Reader<Box<dyn Source>>| r.span().map(|s| s.1 - s.0);
    if ctx.json {
        let side = |k: usize| {
            let (f, r) = files[k];
            json!({
                "file": if f.contains("://") { crate::remote::display_url(f) } else { f.clone() },
                "duration": duration(r).map(num),
                "from": num(ranges[k].0), "to": num(ranges[k].1),
            })
        };
        let mut o = json!({
            "a": side(0), "b": side(1),
            "channels": rows_json,
            "only_a": only[0], "only_b": only[1],
        });
        if changed.is_some() {
            o["hidden"] = json!(hidden);
            o["without_samples"] = json!(without_samples);
        }
        return emit(&o);
    }
    for (k, label) in ["a", "b"].iter().enumerate() {
        let (f, r) = files[k];
        let shown = if f.contains("://") {
            crate::remote::display_url(f)
        } else {
            f.clone()
        };
        match duration(r) {
            Some(d) => println!("{label}  {shown} ({d:.3} s)"),
            None => println!("{label}  {shown} (no data yet)"),
        }
    }
    println!();
    if rows.len() > 1 {
        print!("{}", table(&rows, ""));
    } else if hidden + without_samples == 0 {
        println!("no numeric channels in common");
    }
    if hidden > 0 {
        let channels = if hidden == 1 { "channel" } else { "channels" };
        match changed {
            Some(p) if p > 0.0 => println!(
                "not shown: {hidden} {channels} that changed by less than {p}% (--changed=0 shows every difference)"
            ),
            _ => println!("not shown: {hidden} {channels} with the same numbers"),
        }
    }
    if without_samples > 0 {
        println!("without samples in this window, in both files: {without_samples}");
    }
    for (k, label) in ["a", "b"].iter().enumerate() {
        if !only[k].is_empty() {
            println!("only in {label}: {}", only[k].join(", "));
        }
    }
    Ok(0)
}

fn verify(ctx: &Ctx, rep: &crate::Report) -> Res<i32> {
    let code = if rep.ok() { 0 } else { 1 };
    if ctx.json {
        emit(&json!({
            "ok": rep.ok(), "problems": rep.problems, "notes": rep.notes, "finalized": rep.finalized,
            "segments": rep.segments, "pages": rep.pages, "samples": rep.samples, "overview_levels": rep.overview_levels,
        }))?;
        return Ok(code);
    }
    for n in &rep.notes {
        eprintln!("note: {n}");
    }
    if rep.ok() {
        println!(
            "ok: {} segments, {} pages, {} samples checked",
            rep.segments, rep.pages, rep.samples
        );
    } else {
        for p in &rep.problems {
            println!("problem: {p}");
        }
        println!("{} problems", rep.problems.len());
    }
    Ok(code)
}

fn finalize(
    ctx: &Ctx,
    file: &std::path::Path,
    dry: bool,
    bins: Vec<usize>,
    force: bool,
) -> Res<i32> {
    if file.to_string_lossy().contains("://") {
        return fail("finalize works on local files only; download the file first");
    }
    let f = crate::finalize_with(
        file,
        &crate::FinalizeOptions {
            dry_run: dry,
            overview: bins,
            force,
        },
    )?;
    if ctx.json {
        return emit(&json!({
            "already_finalized": f.already, "dry_run": dry, "dropped_bytes": f.dropped,
            "segments": f.segments, "directory_copy": f.directory_copy,
            "overview_levels": f.overview_levels, "size": f.size,
        }));
    }
    if f.already {
        println!("already finalized; nothing changed");
    } else {
        let verb = if dry { "would drop" } else { "dropped" };
        println!(
            "{} {} bytes of incomplete tail, indexed {} segments{}; size {} bytes",
            verb,
            f.dropped,
            f.segments,
            if f.directory_copy {
                " with a directory copy"
            } else {
                ""
            },
            f.size
        );
        if f.overview_levels > 0 {
            println!("added {} overview levels", f.overview_levels);
        }
    }
    Ok(0)
}
