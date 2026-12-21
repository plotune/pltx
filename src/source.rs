//! Byte sources. Local files, HTTP and S3 differ only here; the reader is the same for all of them.

use std::fs::File;
use std::io;
#[cfg(feature = "remote")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

/// Random access to the bytes of one file.
pub trait Source: Send + Sync {
    /// Size of the file in bytes, fixed for the life of the source.
    fn len(&self) -> u64;
    /// Read exactly `len` bytes at `offset`.
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>>;
    /// True when every read costs a network round trip. The reader then merges nearby reads and issues them in parallel.
    fn is_remote(&self) -> bool {
        false
    }
    /// Requests made and bytes received so far, for sources that count them.
    fn traffic(&self) -> Option<Traffic> {
        None
    }
}

/// Network use of a remote source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traffic {
    pub requests: u64,
    pub bytes: u64,
}

#[cfg(feature = "remote")]
#[derive(Default)]
pub(crate) struct Counter {
    requests: AtomicU64,
    bytes: AtomicU64,
}

#[cfg(feature = "remote")]
impl Counter {
    pub(crate) fn add(&self, bytes: u64) {
        self.requests.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }
    pub(crate) fn get(&self) -> Traffic {
        Traffic {
            requests: self.requests.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
        }
    }
}

/// A local file. The size is taken once, when the source is made: later appends are not seen.
pub struct LocalFile {
    file: File,
    size: u64,
}

impl LocalFile {
    pub fn open(path: impl AsRef<std::path::Path>) -> io::Result<Self> {
        Self::new(File::open(path)?)
    }
    pub fn new(file: File) -> io::Result<Self> {
        let size = file.metadata()?.len();
        Ok(Self { file, size })
    }
}

impl Source for LocalFile {
    fn len(&self) -> u64 {
        self.size
    }
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let end = offset.checked_add(len as u64);
        if end.is_none_or(|e| e > self.size) {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "read past the end of the file",
            ));
        }
        let mut buf = vec![0; len];
        read_exact_at(&self.file, &mut buf, offset)?;
        Ok(buf)
    }
}

#[cfg(unix)]
fn read_exact_at(f: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(f, buf, offset)
}

#[cfg(windows)]
fn read_exact_at(f: &File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match f.seek_read(buf, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// A file held in memory.
pub struct Bytes(pub Vec<u8>);

impl Source for Bytes {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        usize::try_from(offset)
            .ok()
            .and_then(|a| self.0.get(a..a.checked_add(len)?))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "read past the end of the file",
                )
            })
    }
}

impl<S: Source + ?Sized> Source for Box<S> {
    fn len(&self) -> u64 {
        (**self).len()
    }
    fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        (**self).read_at(offset, len)
    }
    fn is_remote(&self) -> bool {
        (**self).is_remote()
    }
    fn traffic(&self) -> Option<Traffic> {
        (**self).traffic()
    }
}

/// Reads many ranges: merges those at most `gap` bytes apart into one read and, for remote sources, issues up to
/// `parallel` reads at once. Results are returned in the order asked.
pub(crate) fn read_many<S: Source + ?Sized>(
    src: &S,
    wants: &[(u64, usize)],
) -> io::Result<Vec<Vec<u8>>> {
    let remote = src.is_remote();
    let (gap, run, parallel) = if remote {
        (64 << 10, 8 << 20, 8)
    } else {
        (0, 8 << 20, 1)
    };
    let mut order: Vec<usize> = (0..wants.len()).collect();
    order.sort_by_key(|&i| wants[i].0);
    // Groups of indexes into `wants` served by one read.
    let mut groups: Vec<(u64, u64, Vec<usize>)> = vec![];
    for i in order {
        let (a, n) = wants[i];
        let b = a + n as u64;
        match groups.last_mut() {
            Some((s, e, g)) if a <= *e + gap && b.max(*e) - *s <= run => {
                *e = (*e).max(b);
                g.push(i);
            }
            _ => groups.push((a, b, vec![i])),
        }
    }
    let fetch = |&(s, e, _): &(u64, u64, Vec<usize>)| src.read_at(s, (e - s) as usize);
    let bufs: Vec<io::Result<Vec<u8>>> = if parallel > 1 && groups.len() > 1 {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<io::Result<Vec<u8>>>>> =
            groups.iter().map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|scope| {
            for _ in 0..parallel.min(groups.len()) {
                scope.spawn(|| loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= groups.len() {
                        break;
                    }
                    *slots[k].lock().unwrap() = Some(fetch(&groups[k]));
                });
            }
        });
        slots
            .into_iter()
            .map(|s| s.into_inner().unwrap().unwrap())
            .collect()
    } else {
        groups.iter().map(fetch).collect()
    };
    let mut out = vec![Vec::new(); wants.len()];
    for ((s, e, g), buf) in groups.iter().zip(bufs) {
        let buf = buf?;
        if buf.len() as u64 != e - s {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the source returned fewer bytes than asked",
            ));
        }
        for &i in g {
            let at = (wants[i].0 - s) as usize;
            out[i] = buf[at..at + wants[i].1].to_vec();
        }
    }
    Ok(out)
}
