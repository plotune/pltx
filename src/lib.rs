//! Reader and tools for PLTX, an open, seekable recording format for signals and CAN.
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

mod analysis;
mod finalize;
mod format;
mod reader;
#[cfg(feature = "remote")]
pub mod remote;
mod source;
mod verify;

#[cfg(feature = "cli")]
pub mod cli;

pub use analysis::{overview, stats, Bin, Overview, OverviewSource, Stats};
pub use finalize::{finalize, Finalized};
pub use format::CAN_WIDTH;
pub use reader::{
    parse_catalog, CanFrame, Channel, Kind, Level, Options, Page, Reader, Segment, LARGE_UNFINISHED,
};
pub use source::{Bytes, LocalFile, Source, Traffic};
pub use verify::{verify, Report};
