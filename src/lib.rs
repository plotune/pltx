//! Reader, writer and tools for PLTX, an open, seekable recording format for signals and CAN.
//!
//! The format is described in FORMAT.md. Open a file with [`Reader::open`] on any [`Source`]: a [`LocalFile`], a
//! [`Bytes`] buffer, or (with the `remote` feature) an HTTP range or S3 source.
//!
//! ```no_run
//! use pltx::{LocalFile, Reader};
//! let r = Reader::open(LocalFile::open("run.pltx")?)?;
//! let id = r.find("speed").unwrap();
//! let (start, end) = r.span().unwrap();
//! let (t, v) = r.read(id, start, start + 10.0)?;
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! Write a file with [`Writer`], then add an overview for plotting with [`finalize`]:
//!
//! ```no_run
//! use pltx::{numeric_channel, Writer, WriterOptions};
//! let mut w = Writer::create("out.pltx", &[numeric_channel("speed", Some("km/h"))], &WriterOptions::default())?;
//! for i in 0..1000 {
//!     w.push(0, 1767225600.0 + i as f64 / 100.0, i as f64)?;
//! }
//! w.finish()?;
//! pltx::finalize("out.pltx", false)?;
//! # Ok::<(), std::io::Error>(())
//! ```

mod analysis;
mod encode;
mod finalize;
mod format;
mod notes;
mod reader;
#[cfg(feature = "remote")]
pub mod remote;
mod source;
mod verify;
mod writer;

#[cfg(feature = "cli")]
pub mod cli;

pub use analysis::{overview, stats, Bin, Overview, OverviewSource, Stats};
pub use finalize::{finalize, finalize_with, FinalizeOptions, Finalized};
pub use format::CAN_WIDTH;
pub use notes::{encode_note, read_notes, Note};
pub use reader::{
    parse_catalog, CanFrame, Channel, Kind, Level, Options, Page, Reader, Segment, LARGE_UNFINISHED,
};
/// Catalog entries are `serde_json` values; re-exported so callers need no extra dependency.
pub use serde_json;
pub use source::{Bytes, LocalFile, Source, Traffic};
pub use verify::{verify, Report};
pub use writer::{can_channel, numeric_channel, Writer, WriterOptions, HINT};
