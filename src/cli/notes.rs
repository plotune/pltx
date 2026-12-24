//! `pltx notes`: list, add, edit and remove the texts of a text channel.

use super::{channel, fail, num, open, time, Ctx, Output, Res};
use crate::{finalize_with, notes, FinalizeOptions, LocalFile, Reader, Source};
use serde_json::{json, Value};
use std::path::PathBuf;

/// Where a changed file goes: a new file, or the file that was read.
#[derive(clap::Args, Clone)]
#[group(required = true, multiple = false)]
pub struct Target {
    /// Write the result to this new file.
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Replace the file that was read. The new file is written and verified next to it first, so a failure leaves
    /// the original as it was.
    #[arg(long)]
    in_place: bool,
}

#[derive(clap::Subcommand)]
pub enum NotesCmd {
    /// The notes of a file, with their index, time and text.
    List {
        file: String,
        /// The text channel to use when the file has several.
        #[arg(short, long)]
        channel: Option<String>,
    },
    /// Add a note at a time: seconds from the start, or an ISO 8601 date.
    Add {
        file: String,
        #[arg(long, allow_hyphen_values = true)]
        at: String,
        text: String,
        /// The text channel to use or create (default: the file's only text channel, or a new one named Notes).
        #[arg(short, long)]
        channel: Option<String>,
        #[command(flatten)]
        target: Target,
    },
    /// Replace the text of the note with this index (from `notes list`). Its time stays.
    Edit {
        file: String,
        index: usize,
        text: String,
        #[arg(short, long)]
        channel: Option<String>,
        #[command(flatten)]
        target: Target,
    },
    /// Remove the note with this index (from `notes list`).
    Remove {
        file: String,
        index: usize,
        #[arg(short, long)]
        channel: Option<String>,
        #[command(flatten)]
        target: Target,
    },
}

pub fn run(ctx: &Ctx, cmd: &NotesCmd) -> Res<i32> {
    match cmd {
        NotesCmd::List { file, channel } => {
            let r = open(file)?;
            let id = text_channel(&r, channel.as_deref())?;
            let list = match id {
                Some(id) => notes::read_notes(&r, id)?,
                None => vec![],
            };
            print_list(ctx, &r, id, &list)
        }
        NotesCmd::Add {
            file,
            at,
            text,
            channel,
            target,
        } => {
            let text = text.clone();
            let at = at.clone();
            rewrite(
                ctx,
                file,
                channel.as_deref(),
                true,
                target,
                move |r, list| {
                    let Some((lo, hi)) = r.span() else {
                        return fail("the file holds no data, so a note has no time to belong to");
                    };
                    let t = time::parse(&at, lo, time::looks_unix(lo))
                        .map_err(|e| super::Fail(format!("--at: {e}"), Value::Null, 1))?;
                    if !(lo..=hi).contains(&t) {
                        return fail(format!(
                            "--at is outside the recording, which runs from 0 to {} s",
                            hi - lo
                        ));
                    }
                    notes::encode_note(&text)?;
                    // After the notes already at this time.
                    let k = list.partition_point(|n| n.time <= t);
                    list.insert(k, notes::Note { time: t, text });
                    Ok(())
                },
            )
        }
        NotesCmd::Edit {
            file,
            index,
            text,
            channel,
            target,
        } => {
            let text = text.clone();
            let i = *index;
            rewrite(
                ctx,
                file,
                channel.as_deref(),
                false,
                target,
                move |_, list| {
                    notes::encode_note(&text)?;
                    let n = list.len();
                    match list.get_mut(i) {
                        Some(note) => {
                            note.text = text;
                            Ok(())
                        }
                        None => fail(format!("no note {i}; the file has {n}")),
                    }
                },
            )
        }
        NotesCmd::Remove {
            file,
            index,
            channel,
            target,
        } => {
            let i = *index;
            rewrite(
                ctx,
                file,
                channel.as_deref(),
                false,
                target,
                move |_, list| {
                    if i >= list.len() {
                        return fail(format!("no note {i}; the file has {}", list.len()));
                    }
                    list.remove(i);
                    Ok(())
                },
            )
        }
    }
}

/// The text channel to use: the named one, or the file's only one. None when the file has none (or the named
/// channel does not exist yet, for `add`).
fn text_channel<S: Source>(r: &Reader<S>, name: Option<&str>) -> Res<Option<usize>> {
    if let Some(n) = name {
        if r.find(n).is_none() {
            return Ok(None);
        }
        let id = channel(r, n)?;
        if !r.channels()[id].is_text() {
            return fail(format!("{n:?} is not a text channel"));
        }
        return Ok(Some(id));
    }
    let ids: Vec<usize> = (0..r.channels().len())
        .filter(|&i| r.channels()[i].is_text())
        .collect();
    match ids.len() {
        0 => Ok(None),
        1 => Ok(Some(ids[0])),
        _ => fail(format!(
            "the file has several text channels ({}); choose one with -c",
            ids.iter()
                .map(|&i| r.channels()[i].name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn print_list<S: Source>(
    ctx: &Ctx,
    r: &Reader<S>,
    id: Option<usize>,
    list: &[notes::Note],
) -> Res<i32> {
    let lo = r.span().map_or(0.0, |s| s.0);
    let unix = time::looks_unix(lo);
    if ctx.json {
        return super::emit(&json!({
            "channel": id.map(|i| r.channels()[i].name.clone()),
            "notes": list.iter().enumerate().map(|(i, n)| {
                let mut o = json!({"index": i, "time": num(n.time), "offset": num(n.time - lo), "text": n.text});
                if unix {
                    o["time_iso"] = json!(time::iso(n.time));
                }
                o
            }).collect::<Vec<_>>(),
        }));
    }
    if list.is_empty() {
        println!("no notes");
    }
    for (i, n) in list.iter().enumerate() {
        let when = if unix {
            time::iso(n.time)
        } else {
            format!("{} s", n.time - lo)
        };
        println!("{i}  {when}  {}", n.text.replace('\n', "\\n"));
    }
    Ok(0)
}

/// Copy the file with its text channel's notes changed by `change`, to a new file or in place.
fn rewrite(
    ctx: &Ctx,
    file: &str,
    name: Option<&str>,
    may_create: bool,
    target: &Target,
    change: impl FnOnce(&Reader<Box<dyn Source>>, &mut Vec<notes::Note>) -> Res<()>,
) -> Res<i32> {
    if file.contains("://") {
        return fail("notes can only be changed in a local file");
    }
    let r = open(file)?;
    if target.in_place && r.ignored_tail() > 0 {
        return fail(format!(
            "{file} ends with {} bytes after its last usable commit, which replacing it would lose; write the notes \
             to a new file with -o, or run `pltx finalize` on the file first",
            r.ignored_tail()
        ));
    }
    let found = text_channel(&r, name)?;
    let mut catalog: Vec<Value> = r.channels().iter().map(|c| c.json.clone()).collect();
    super::edit::tidy(&mut catalog);
    let (id, mut list) = match found {
        Some(id) => (id, notes::read_notes(&r, id)?),
        None if may_create => {
            let n = name.unwrap_or("Notes");
            if r.find(n).is_some() {
                return fail(format!(
                    "a channel named {n:?} already exists; name the notes channel with -c"
                ));
            }
            catalog.push(json!({"name": n, "text": true}));
            (catalog.len() - 1, vec![])
        }
        None => return fail("the file has no notes"),
    };
    change(&r, &mut list)?;
    let mut t = vec![];
    let mut v = vec![];
    for n in &list {
        // Existing texts are written back as read, empty ones included; only new text is checked.
        let s: Vec<f64> = n
            .text
            .chars()
            .map(|c| c as u32 as f64)
            .chain([0.0])
            .collect();
        t.extend(std::iter::repeat_n(n.time, s.len()));
        v.extend(s);
    }
    // Replace the file a link points to, not the link.
    let src = if target.in_place {
        std::fs::canonicalize(file)?
    } else {
        PathBuf::from(file)
    };
    let src = src.as_path();
    let out = match (&target.output, target.in_place) {
        (Some(o), _) => o.clone(),
        _ => {
            let base = src.file_name().map(|f| f.to_string_lossy().into_owned());
            src.with_file_name(format!(
                ".{}.notes-{}.tmp",
                base.unwrap_or_default(),
                std::process::id()
            ))
        }
    };
    let guard = Output::claim(&out)?;
    let widths = super::edit::widths(&catalog)?;
    let mut wr = super::edit::writer(&out, &catalog, r.created(), None)?;
    let segs = r.segments();
    if segs.is_empty() && !t.is_empty() {
        return fail("the file holds no data, so a note has no time to belong to");
    }
    // Each note goes into the first segment that ends at or after its time, so times never go back after a commit.
    let mut k = 0;
    for (j, s) in segs.iter().enumerate() {
        for (c, w) in widths.iter().enumerate() {
            if c == id {
                let end = if j + 1 == segs.len() {
                    t.len()
                } else {
                    k + t[k..].partition_point(|&x| x <= s.end)
                };
                if end > k {
                    wr.push_many(c, &t[k..end], &v[k..end])?;
                }
                k = end;
            } else if c < r.channels().len() {
                let mut tt = vec![];
                let mut vv = vec![];
                r.segment_pages(j, c, f64::NEG_INFINITY, f64::INFINITY, |p| {
                    tt.extend(p.times);
                    vv.extend(p.values);
                    Ok(true)
                })?;
                super::edit::push(&mut wr, c, *w, &tt, &vv)?;
            }
        }
        wr.commit()?;
    }
    wr.finish()?;
    let mut bins: Vec<usize> = r.overview_levels()?.iter().map(|l| l.bins).collect();
    bins.sort_unstable();
    bins.dedup();
    finalize_with(
        &out,
        &FinalizeOptions {
            dry_run: false,
            overview: bins,
            force: false,
        },
    )?;
    let rep = crate::verify(LocalFile::open(&out)?);
    if !rep.ok() {
        return fail(format!(
            "the new file did not verify, so nothing was replaced: {}",
            rep.problems.join("; ")
        ));
    }
    drop(r);
    let shown = if target.in_place {
        std::fs::set_permissions(&out, std::fs::metadata(src)?.permissions())?;
        std::fs::rename(&out, src)?;
        src.to_path_buf()
    } else {
        out.clone()
    };
    guard.keep();
    if ctx.json {
        super::emit(&json!({"output": shown.display().to_string(), "notes": list.len()}))?;
    } else {
        let n = list.len();
        println!(
            "wrote {} ({n} note{})",
            shown.display(),
            if n == 1 { "" } else { "s" }
        );
    }
    Ok(0)
}
