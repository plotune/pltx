//! `pltx compare`: the numbers of two recordings side by side, as a table, as JSON and for Python.

use super::change::{self, Change, Side};
use super::*;

/// One file: its name as shown, its reader, and the window to read in file time.
pub struct Input<'a> {
    file: String,
    reader: &'a Reader<Box<dyn Source>>,
    from: f64,
    to: f64,
}

impl<'a> Input<'a> {
    pub fn new(file: &str, reader: &'a Reader<Box<dyn Source>>, from: f64, to: f64) -> Self {
        Input {
            file: display(file),
            reader,
            from,
            to,
        }
    }
}

struct Row {
    name: String,
    units: [Option<String>; 2],
    sides: [Side; 2],
    change: Change,
    /// `change` is one that slow noise explains as well.
    uncertain: bool,
}

pub(super) struct Comparison<'a> {
    files: [Input<'a>; 2],
    rows: Vec<Row>,
    only: [Vec<String>; 2],
    changed: Option<f64>,
    /// Name, what changed and by how many percent, for channels whose difference slow noise can explain.
    possible: Vec<(String, &'static str, f64)>,
    hidden: usize,
    without_samples: usize,
}

/// The result of `pltx compare --json` for two open files.
pub fn compare_json(
    files: [Input; 2],
    names: &[String],
    changed: Option<f64>,
) -> Result<Value, String> {
    match compare(files, names, changed) {
        Ok(c) => Ok(c.json()),
        Err(e) => Err(e.0),
    }
}

/// Seconds from the start of the recording: whole microseconds where they lead back to the same stored time, so that a
/// Unix time in a 64-bit float gives 30 and not 29.999999999.
pub fn offset<S: Source>(r: &Reader<S>, t: Option<f64>) -> Option<f64> {
    let (start, _) = r.span()?;
    let exact = t? - start;
    let short = micro(exact);
    Some(if start + short == t? { short } else { exact })
}

pub(super) fn micro(t: f64) -> f64 {
    (t * 1e6).round() / 1e6
}

/// Channels to compare, by their number in each file, and the names that only one file has.
fn pairs(files: &[Input; 2], names: &[String]) -> Res<(Vec<[usize; 2]>, [Vec<String>; 2])> {
    let readers = [files[0].reader, files[1].reader];
    // In the order of the first file, then names only the second file has.
    let mut order: Vec<String> = names.to_vec();
    if names.is_empty() {
        for r in readers {
            for id in numeric_ids(r, &[])? {
                let n = &r.channels()[id].name;
                if !order.contains(n) {
                    order.push(n.clone());
                }
            }
        }
    }
    let mut both = vec![];
    let mut only: [Vec<String>; 2] = [vec![], vec![]];
    for n in order {
        let [a, b] = readers.map(|r| {
            if names.is_empty() {
                let numeric = |c: &crate::Channel| c.kind == Kind::Numeric && !c.is_text();
                r.find(&n).filter(|&i| numeric(&r.channels()[i]))
            } else {
                channel(r, &n).ok()
            }
        });
        match (a, b) {
            (Some(x), Some(y)) => {
                for (r, id) in readers.iter().zip([x, y]) {
                    if r.channels()[id].kind != Kind::Numeric {
                        return fail(format!(
                            "{n:?} is a CAN channel; statistics need numeric channels"
                        ));
                    }
                }
                both.push([x, y]);
            }
            (None, None) => {
                // An explicit name missing from both files: report it like the other commands do.
                channel(readers[0], &n)?;
                return fail(format!("no channel named {n:?} in either file"));
            }
            (x, _) => only[usize::from(x.is_none())].push(n),
        }
    }
    Ok((both, only))
}

pub(super) fn compare<'a>(
    files: [Input<'a>; 2],
    names: &[String],
    changed: Option<f64>,
) -> Res<Comparison<'a>> {
    let (both, only) = pairs(&files, names)?;
    let secs = [0, 1].map(|k| {
        let f = &files[k];
        let covered = |(lo, hi): (f64, f64)| (f.to.min(hi) - f.from.max(lo)).max(0.0);
        f.reader.span().map_or(0.0, covered)
    });
    // Blocks are equally long in both files, so that they line up from the start of each window.
    let block = secs[0].min(secs[1]) / change::BLOCKS as f64;
    let sides = parallel(both.len() * 2, |i| {
        let (f, id) = (&files[i % 2], both[i / 2][i % 2]);
        let mut side = Side {
            secs: secs[i % 2],
            ..Default::default()
        };
        if f.from <= f.to {
            let count = if block > 0.0 { change::BLOCKS } else { 0 };
            let from = f.reader.span().map_or(f.from, |(lo, _)| f.from.max(lo));
            (side.stats, side.blocks) =
                crate::analysis::stats_blocks(f.reader, id, from, f.to, count, block)
                    .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", f.file)))?;
        }
        Ok(side)
    })?;
    let mut out = Comparison {
        files,
        rows: vec![],
        only,
        changed,
        possible: vec![],
        hidden: 0,
        without_samples: 0,
    };
    let mut sides = sides.into_iter();
    for ids in both {
        let (Some(a), Some(b)) = (sides.next(), sides.next()) else {
            break;
        };
        let channel = |k: usize| &out.files[k].reader.channels()[ids[k]];
        let units = [0, 1].map(|k| channel(k).unit.clone());
        let name = channel(0).name.clone();
        let mut change = change::change(&a, &b);
        if units[0] != units[1] && change.percent == 0.0 {
            change.what = "unit";
        }
        if let Some(least) = changed {
            if a.stats.count + b.stats.count == 0 {
                out.without_samples += 1;
                continue;
            }
            if units[0] == units[1] && (!change.any || change.percent < least) {
                let (what, percent) = change.possible;
                if change.any && percent >= least {
                    out.possible.push((name, what, percent));
                } else {
                    out.hidden += 1;
                }
                continue;
            }
        }
        // The row stays, for its unit or because all are shown: say what may have changed.
        let limit = changed.filter(|p| *p > 0.0).unwrap_or(10.0);
        let uncertain = change.percent < limit && change.possible.1 >= limit;
        if uncertain {
            (change.what, change.percent) = change.possible;
        }
        out.rows.push(Row {
            uncertain,
            name,
            units,
            sides: [a, b],
            change,
        });
    }
    if changed.is_some() {
        // Stable: equal changes keep the order of the file.
        out.rows.sort_by(|x, y| {
            (y.change.percent.total_cmp(&x.change.percent))
                .then(y.relative().total_cmp(&x.relative()))
        });
        out.possible.sort_by(|x, y| y.2.total_cmp(&x.2));
    }
    Ok(out)
}

impl Row {
    fn mean_diff(&self) -> Option<f64> {
        Some(self.sides[1].stats.mean? - self.sides[0].stats.mean?)
    }

    /// Difference of the means relative to the larger one.
    fn relative(&self) -> f64 {
        let level = |k: usize| self.sides[k].stats.mean.unwrap_or(0.0).abs();
        self.mean_diff()
            .map_or(0.0, |d| d.abs() / level(0).max(level(1)))
    }
}

impl Comparison<'_> {
    pub fn json(&self) -> Value {
        let side = |k: usize| {
            let f = &self.files[k];
            json!({
                "file": f.file, "duration": f.reader.span().map(|s| num(s.1 - s.0)),
                "from": num(f.from), "to": num(f.to),
            })
        };
        let channels: Vec<Value> = self.rows.iter().map(|row| {
            let stats = |k: usize| {
                let s = &row.sides[k].stats;
                let round = |x: Option<f64>| x.map(|v| num(round6(v)));
                let at = |t| offset(self.files[k].reader, t);
                json!({
                    "count": s.count, "non_finite": s.non_finite,
                    "min": round(s.min), "max": round(s.max), "mean": round(s.mean), "std": round(s.std),
                    "min_at": at(s.min_at), "max_at": at(s.max_at),
                })
            };
            let (what, percent) = (row.change.what, row.change.percent);
            let mut o = json!({
                "name": row.name, "unit": row.units[0], "a": stats(0), "b": stats(1),
                "mean_diff": row.mean_diff().map(|d| num(round6(d))),
                "changed": (percent > 0.0 || what == "unit").then_some(what),
                "change_percent": num(round6(percent)),
            });
            if row.uncertain {
                o["uncertain"] = json!(true);
            }
            if row.units[0] != row.units[1] {
                o["unit_b"] = json!(row.units[1]);
            }
            o
        }).collect();
        let mut o = json!({
            "a": side(0), "b": side(1), "channels": channels,
            "only_a": self.only[0], "only_b": self.only[1],
        });
        if self.changed.is_some() {
            let possible = |(name, what, percent): &(String, &str, f64)| json!({ "name": name, "changed": what, "change_percent": round6(*percent) });
            o["possible"] = self.possible.iter().map(possible).collect();
            o["hidden"] = json!(self.hidden);
            o["without_samples"] = json!(self.without_samples);
        }
        o
    }

    /// What changed, and for a minimum or maximum when: `min 971% (b at 30 s)`.
    fn change_cell(&self, row: &Row) -> String {
        let Change { percent, what, .. } = row.change;
        let mut cell = match percent {
            _ if what == "unit" => return "unit".into(),
            0.0 => return "-".into(),
            p if p.is_infinite() => return what.into(),
            p if p < 1.0 => format!("{what} <1%"),
            p if row.uncertain => return format!("{what} {p:.0}%?"),
            p => format!("{what} {p:.0}%"),
        };
        let [a, b] = [&row.sides[0].stats, &row.sides[1].stats];
        let (in_b, times) = match what {
            "min" => (b.min < a.min, [a.min_at, b.min_at]),
            "max" => (b.max > a.max, [a.max_at, b.max_at]),
            _ => return cell,
        };
        let k = usize::from(in_b);
        if let Some(t) = offset(self.files[k].reader, times[k]).map(micro) {
            cell += &format!(" ({} at {t} s)", ["a", "b"][k]);
        }
        cell
    }

    pub fn print(&self) {
        for (label, f) in ["a", "b"].iter().zip(&self.files) {
            match f.reader.span() {
                Some((lo, hi)) => println!("{label}  {} ({:.3} s)", f.file, hi - lo),
                None => println!("{label}  {} (no data yet)", f.file),
            }
        }
        println!();
        let head = [
            "name", "unit", "count a", "count b", "min a", "min b", "max a", "max b", "mean a",
            "mean b", "std a", "std b", "mean b-a", "change",
        ];
        let mut rows = vec![head.map(String::from).to_vec()];
        for row in &self.rows {
            let [a, b] = [&row.sides[0].stats, &row.sides[1].stats];
            let unit = |k: usize| row.units[k].clone().unwrap_or_default();
            let count = |s: &crate::Stats| match (s.count, s.non_finite) {
                (all, 0) => all.to_string(),
                (all, n) => format!("{all} ({n} non-finite)"),
            };
            rows.push(vec![
                row.name.clone(),
                if row.units[0] == row.units[1] {
                    unit(0)
                } else {
                    format!("{} | {}", unit(0), unit(1))
                },
                count(a),
                count(b),
                short(a.min),
                short(b.min),
                short(a.max),
                short(b.max),
                short(a.mean),
                short(b.mean),
                short(a.std),
                short(b.std),
                short(row.mean_diff()),
                self.change_cell(row),
            ]);
        }
        let hidden = self.hidden;
        if rows.len() > 1 {
            print!("{}", table(&rows, ""));
        } else if hidden + self.possible.len() + self.without_samples == 0 {
            println!("no numeric channels in common");
        }
        if !self.possible.is_empty() {
            let list = self.possible.iter();
            let list: Vec<_> = list
                .map(|(n, what, p)| format!("{n} ({what} {p:.0}%)"))
                .collect();
            println!(
                "slow noise, or a fault in part of the run: {}",
                list.join(", ")
            );
        }
        if hidden > 0 {
            let channels = if hidden == 1 { "channel" } else { "channels" };
            match self.changed {
                Some(p) if p > 0.0 => println!(
                    "not shown: {hidden} {channels} that changed by less than {p}% (--changed=0 shows every difference)"
                ),
                _ => println!("not shown: {hidden} {channels} with the same numbers"),
            }
        }
        if self.without_samples > 0 {
            println!(
                "without samples in this window, in both files: {}",
                self.without_samples
            );
        }
        for (label, names) in ["a", "b"].iter().zip(&self.only) {
            if !names.is_empty() {
                println!("only in {label}: {}", names.join(", "));
            }
        }
    }
}
