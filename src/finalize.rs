//! Finalize a recording: drop the incomplete tail and append the root index, so readers need no commit walk.

use crate::format::*;
use crate::reader::{Options, Reader};
use crate::source::{LocalFile, Source};
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

/// What [`finalize`] did or, with `dry_run`, would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finalized {
    /// The file already ended with a root index; nothing was changed.
    pub already: bool,
    /// Bytes of incomplete tail removed.
    pub dropped: u64,
    pub segments: u64,
    /// A compressed directory copy (DIR3) was added. It lets remote readers skip one request per segment.
    pub directory_copy: bool,
    pub size: u64,
}

/// Directory copies larger than this are not written (FORMAT.md limit).
const DIR3_MAX: usize = 65536;

/// Finalize the local file at `path`. Bytes after the last valid commit are removed, then a directory copy (when it
/// fits), the root index and an END3 footer are appended. Do not run this on a file a recorder is still writing.
pub fn finalize(path: impl AsRef<Path>, dry_run: bool) -> io::Result<Finalized> {
    let path = path.as_ref();
    let r = Reader::open_with(LocalFile::open(path)?, &Options::default())?;
    let file_size = r.source().len();
    if r.is_finalized() && r.ignored_tail() == 0 {
        return Ok(Finalized {
            already: true,
            dropped: 0,
            segments: r.segments().len() as u64,
            directory_copy: r.has_directory_copy(),
            size: file_size,
        });
    }
    let end = r.committed_len();
    let mut dirs = vec![];
    for j in 0..r.segments().len() {
        dirs.extend(r.directory(j)?);
    }
    let mut tail = vec![];
    let dir3 = !dirs.is_empty() && dirs.len() <= DIR3_MAX;
    let mut dir_len = 0u32;
    if dir3 {
        let b = make_block(&stored_frame(&dirs));
        dir_len = b.len() as u32;
        tail.extend(b);
    }
    let mut root = Vec::with_capacity(24 * r.segments().len());
    for s in r.segments() {
        root.extend(s.start.to_le_bytes());
        root.extend(s.end.to_le_bytes());
        root.extend(s.dir.to_le_bytes());
    }
    let root = make_block(&root);
    let root_at = end + tail.len() as u64;
    let root_len = root.len() as u32;
    tail.extend(root);
    let mut foot = Vec::with_capacity(36);
    foot.extend(b"END3");
    foot.extend(root_at.to_le_bytes());
    foot.extend(root_len.to_le_bytes());
    if dir3 {
        foot.extend(b"DIR3");
        foot.extend(dir_len.to_le_bytes());
    } else {
        foot.extend([0; 8]);
    }
    foot.extend([0; 12]);
    tail.extend(make_block(&foot));
    let out = Finalized {
        already: false,
        dropped: file_size - end,
        segments: r.segments().len() as u64,
        directory_copy: dir3,
        size: end + tail.len() as u64,
    };
    if dry_run {
        return Ok(out);
    }
    drop(r);
    let mut f = OpenOptions::new().write(true).open(path)?;
    ensure(
        f.metadata()?.len() == file_size,
        "the file changed while it was being finalized",
    )?;
    f.set_len(end)?;
    use std::io::Seek;
    f.seek(io::SeekFrom::Start(end))?;
    f.write_all(&tail)?;
    f.sync_all()?;
    Ok(out)
}
