//! Python bindings. The `pltxfile` package wraps these and turns the bytes into numpy arrays.
#![allow(clippy::type_complexity)]

use pltx::{Kind, Reader, Source};
use pyo3::exceptions::{PyKeyError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyByteArray, PyDict, PyList};

fn err(e: std::io::Error) -> PyErr {
    match e.kind() {
        std::io::ErrorKind::InvalidData => PyValueError::new_err(e.to_string()),
        // FileNotFoundError, PermissionError, FileExistsError and so on, by kind.
        _ => PyErr::from(e),
    }
}

#[pyclass(module = "pltxfile._pltxfile")]
struct File {
    location: String,
    r: Reader<Box<dyn Source>>,
}

impl File {
    fn id(&self, name: &str) -> PyResult<usize> {
        self.r.find(name).ok_or_else(|| {
            let mut names: Vec<&str> = self.r.channels().iter().map(|c| c.name.as_str()).collect();
            names.sort_by_key(|n| !n.to_lowercase().contains(&name.to_lowercase()));
            names.truncate(5);
            PyKeyError::new_err(format!(
                "no channel named {name:?}; closest: {}",
                names.join(", ")
            ))
        })
    }
    /// Seconds from the start of the recording to absolute file time; None means the whole recording.
    fn window(&self, start: Option<f64>, end: Option<f64>) -> (f64, f64) {
        match self.r.span() {
            Some((lo, hi)) => (start.map_or(lo, |s| lo + s), end.map_or(hi, |e| lo + e)),
            None => (0.0, -1.0),
        }
    }
}

#[pymethods]
impl File {
    #[new]
    fn new(py: Python<'_>, location: &str) -> PyResult<Self> {
        let location = location.to_owned();
        let source = location.clone();
        let warn = |m: &str| eprintln!("pltx warning: {m}");
        py.detach(move || {
            let src = pltx::remote::open_any(&source)?;
            Reader::open_with(
                src,
                &pltx::Options {
                    warn: &warn,
                    ..Default::default()
                },
            )
        })
        .map(|r| File { location, r })
        .map_err(err)
    }

    fn channels<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        let list = PyList::empty(py);
        for (i, c) in self.r.channels().iter().enumerate() {
            let d = PyDict::new(py);
            d.set_item("name", &c.name)?;
            d.set_item(
                "kind",
                if c.kind == Kind::Can {
                    "can"
                } else {
                    "numeric"
                },
            )?;
            d.set_item("unit", &c.unit)?;
            d.set_item("description", &c.description)?;
            d.set_item("source", &c.source)?;
            d.set_item("text", c.is_text())?;
            d.set_item(
                "enum",
                c.labels
                    .iter()
                    .map(|(v, s)| (*v, s.clone()))
                    .collect::<Vec<_>>(),
            )?;
            // Kept in copies made from this list, so that rounded values are not taken for exact ones.
            if let (0, Some(p)) = (i, self.r.tolerance_percent()) {
                d.set_item("tolerance_percent", p)?;
            }
            list.append(d)?;
        }
        Ok(list)
    }

    fn span(&self) -> Option<(f64, f64)> {
        self.r.span()
    }

    fn finalized(&self) -> bool {
        self.r.is_finalized()
    }

    fn segments(&self) -> usize {
        self.r.segments().len()
    }

    fn created(&self) -> Option<f64> {
        self.r.created()
    }

    fn tolerance_percent(&self) -> Option<f64> {
        self.r.tolerance_percent()
    }

    fn meta(&self) -> Vec<(String, String)> {
        self.r.meta()
    }

    fn notes(&self, name: &str) -> PyResult<Vec<(f64, String)>> {
        let id = self.id(name)?;
        Ok(pltx::read_notes(&self.r, id)
            .map_err(err)?
            .into_iter()
            .map(|n| (n.time, n.text))
            .collect())
    }

    /// Times and values of one channel as little-endian bytes: 8 per time, 8 per number or 72 per CAN frame.
    #[pyo3(signature = (name, start=None, end=None))]
    fn read_raw<'py>(
        &self,
        py: Python<'py>,
        name: &str,
        start: Option<f64>,
        end: Option<f64>,
    ) -> PyResult<(
        Bound<'py, PyByteArray>,
        Bound<'py, PyByteArray>,
        &'static str,
    )> {
        let id = self.id(name)?;
        let (a, b) = self.window(start, end);
        let kind = if self.r.channels()[id].kind == Kind::Can {
            "can"
        } else {
            "numeric"
        };
        let (t, v) = py
            .detach(|| {
                let (mut t, mut v) = (Vec::new(), Vec::new());
                if a <= b {
                    self.r.pages(id, a, b, |p| {
                        t.extend(p.times.iter().flat_map(|x| x.to_le_bytes()));
                        v.extend(p.values);
                        Ok(true)
                    })?;
                }
                Ok::<_, std::io::Error>((t, v))
            })
            .map_err(err)?;
        // Byte arrays, so the numpy arrays made from them are writable.
        Ok((PyByteArray::new(py, &t), PyByteArray::new(py, &v), kind))
    }

    #[pyo3(signature = (name, start=None, end=None))]
    fn count(
        &self,
        py: Python<'_>,
        name: &str,
        start: Option<f64>,
        end: Option<f64>,
    ) -> PyResult<u64> {
        let id = self.id(name)?;
        let (a, b) = self.window(start, end);
        if a > b {
            return Ok(0);
        }
        py.detach(|| self.r.count(id, a, b)).map_err(err)
    }

    #[pyo3(signature = (name, start=None, end=None))]
    fn stats<'py>(
        &self,
        py: Python<'py>,
        name: &str,
        start: Option<f64>,
        end: Option<f64>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let id = self.id(name)?;
        let (a, b) = self.window(start, end);
        let s = if a <= b {
            py.detach(|| pltx::stats(&self.r, id, a, b)).map_err(err)?
        } else {
            pltx::Stats::default()
        };
        let d = PyDict::new(py);
        d.set_item("count", s.count)?;
        d.set_item("non_finite", s.non_finite)?;
        d.set_item("min", s.min)?;
        d.set_item("max", s.max)?;
        d.set_item("mean", s.mean)?;
        d.set_item("std", s.std)?;
        d.set_item("min_at", pltx::cli::offset(&self.r, s.min_at))?;
        d.set_item("max_at", pltx::cli::offset(&self.r, s.max_at))?;
        Ok(d)
    }

    /// (source, rows) with rows of (start, end, first, min, max, last); source is "index" or "scan".
    #[pyo3(signature = (name, bins=1024, start=None, end=None))]
    fn overview(
        &self,
        py: Python<'_>,
        name: &str,
        bins: usize,
        start: Option<f64>,
        end: Option<f64>,
    ) -> PyResult<(&'static str, Vec<(f64, f64, f64, f64, f64, f64)>)> {
        let id = self.id(name)?;
        let (a, b) = self.window(start, end);
        let ov = py
            .detach(|| pltx::overview(&self.r, id, a, b, bins, true))
            .map_err(err)?
            .expect("scan always answers");
        let source = if ov.source == pltx::OverviewSource::Index {
            "index"
        } else {
            "scan"
        };
        Ok((
            source,
            ov.bins
                .iter()
                .map(|x| (x.start, x.end, x.first, x.min, x.max, x.last))
                .collect(),
        ))
    }

    fn traffic(&self) -> Option<(u64, u64)> {
        self.r.traffic().map(|t| (t.requests, t.bytes))
    }
}

/// Check a file. Returns a dict with "ok", "problems", "notes" and counts.
#[pyfunction]
fn verify<'py>(py: Python<'py>, location: &str) -> PyResult<Bound<'py, PyDict>> {
    let location = location.to_owned();
    let rep = py
        .detach(move || pltx::remote::open_any(&location).map(pltx::verify))
        .map_err(err)?;
    let d = PyDict::new(py);
    d.set_item("ok", rep.ok())?;
    d.set_item("problems", rep.problems)?;
    d.set_item("notes", rep.notes)?;
    d.set_item("finalized", rep.finalized)?;
    d.set_item("segments", rep.segments)?;
    d.set_item("pages", rep.pages)?;
    d.set_item("samples", rep.samples)?;
    d.set_item("overview_levels", rep.overview_levels)?;
    Ok(d)
}

/// Finalize a local file. Returns a dict describing what changed.
#[pyfunction]
#[pyo3(signature = (path, dry_run=false, overview=vec![1024], force=false))]
fn finalize<'py>(
    py: Python<'py>,
    path: std::path::PathBuf,
    dry_run: bool,
    overview: Vec<usize>,
    force: bool,
) -> PyResult<Bound<'py, PyDict>> {
    let opts = pltx::FinalizeOptions {
        dry_run,
        overview,
        force,
    };
    let f = py
        .detach(move || pltx::finalize_with(&path, &opts))
        .map_err(err)?;
    let d = PyDict::new(py);
    d.set_item("already_finalized", f.already)?;
    d.set_item("dropped_bytes", f.dropped)?;
    d.set_item("segments", f.segments)?;
    d.set_item("directory_copy", f.directory_copy)?;
    d.set_item("overview_levels", f.overview_levels)?;
    d.set_item("size", f.size)?;
    Ok(d)
}

/// Writes a new file. The `pltxfile.Writer` class wraps this.
#[pyclass(module = "pltxfile._pltxfile")]
struct Writer {
    w: Option<pltx::Writer<std::io::BufWriter<std::fs::File>>>,
    path: std::path::PathBuf,
    names: Vec<String>,
}

impl Writer {
    fn get(
        &mut self,
        name: &str,
    ) -> PyResult<(usize, &mut pltx::Writer<std::io::BufWriter<std::fs::File>>)> {
        let id = self
            .names
            .iter()
            .position(|n| n == name)
            .ok_or_else(|| PyKeyError::new_err(format!("no channel named {name:?}")))?;
        let w = self
            .w
            .as_mut()
            .ok_or_else(|| PyValueError::new_err("the writer is closed"))?;
        Ok((id, w))
    }
}

fn floats(b: &[u8]) -> Vec<f64> {
    b.as_chunks::<8>()
        .0
        .iter()
        .map(|c| f64::from_le_bytes(*c))
        .collect()
}

#[pymethods]
impl Writer {
    /// `catalog` is a JSON array of channel objects.
    #[new]
    #[pyo3(signature = (path, catalog, created=None, segment_samples=1 << 20, overwrite=false, tolerance_percent=None))]
    fn new(
        path: std::path::PathBuf,
        catalog: &str,
        created: Option<f64>,
        segment_samples: usize,
        overwrite: bool,
        tolerance_percent: Option<f64>,
    ) -> PyResult<Self> {
        let cat: Vec<serde_json::Value> =
            serde_json::from_str(catalog).map_err(|e| PyValueError::new_err(e.to_string()))?;
        let names = pltx::parse_catalog(&cat)
            .map_err(err)?
            .into_iter()
            .map(|c| c.name)
            .collect();
        let opts = pltx::WriterOptions {
            created,
            segment_samples,
            hint: true,
            tolerance_percent,
        };
        let w = if overwrite {
            pltx::Writer::create(&path, &cat, &opts)
        } else {
            pltx::Writer::create_new(&path, &cat, &opts)
        }
        .map_err(err)?;
        Ok(Writer {
            w: Some(w),
            path,
            names,
        })
    }

    /// Times and values as little-endian float64 bytes.
    fn write(&mut self, py: Python<'_>, name: &str, times: &[u8], values: &[u8]) -> PyResult<()> {
        let (t, v) = (floats(times), floats(values));
        let (id, w) = self.get(name)?;
        py.detach(|| w.push_many(id, &t, &v)).map_err(err)
    }

    /// Times as float64 bytes, frames as 72-byte records.
    fn write_can(
        &mut self,
        py: Python<'_>,
        name: &str,
        times: &[u8],
        records: &[u8],
    ) -> PyResult<()> {
        let t = floats(times);
        let (id, w) = self.get(name)?;
        py.detach(|| w.push_can_records(id, &t, records))
            .map_err(err)
    }

    fn commit(&mut self, py: Python<'_>) -> PyResult<()> {
        match self.w.as_mut() {
            Some(w) => py.detach(|| w.commit()).map_err(err),
            None => Err(PyValueError::new_err("the writer is closed")),
        }
    }

    /// Finish the file and add overview levels with these bin counts. Returns the file size.
    fn close(&mut self, py: Python<'_>, overview: Vec<usize>) -> PyResult<u64> {
        let Some(w) = self.w.take() else {
            return Ok(std::fs::metadata(&self.path)?.len());
        };
        let path = self.path.clone();
        py.detach(move || {
            w.finish()?;
            let opts = pltx::FinalizeOptions {
                overview,
                ..Default::default()
            };
            let f = pltx::finalize_with(&path, &opts)?;
            // The writer committed everything, so finalize must not find a tail to drop.
            if f.dropped > 0 {
                return Err(std::io::Error::other(format!(
                    "finalize dropped {} bytes the writer had written; the file is damaged",
                    f.dropped
                )));
            }
            Ok(f.size)
        })
        .map_err(err)
    }
}

/// The object of `pltx compare --json`, as JSON text.
#[pyfunction]
#[pyo3(signature = (a, b, names, start=None, end=None, changed=None))]
fn compare(
    py: Python<'_>,
    a: &File,
    b: &File,
    names: Vec<String>,
    start: Option<f64>,
    end: Option<f64>,
    changed: Option<f64>,
) -> PyResult<String> {
    let (wa, wb) = (a.window(start, end), b.window(start, end));
    let files = [
        pltx::cli::Input::new(&a.location, &a.r, wa.0, wa.1),
        pltx::cli::Input::new(&b.location, &b.r, wb.0, wb.1),
    ];
    py.detach(|| pltx::cli::compare_json(files, &names, changed))
        .map(|v| v.to_string())
        .map_err(PyValueError::new_err)
}

/// Run the `pltx` command with these arguments. Returns the exit code.
#[pyfunction]
fn cli_main(py: Python<'_>, argv: Vec<String>) -> i32 {
    py.detach(move || pltx::cli::run(argv.into_iter().map(Into::into).collect()))
}

#[pymodule]
fn _pltxfile(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<File>()?;
    m.add_class::<Writer>()?;
    m.add_function(wrap_pyfunction!(verify, m)?)?;
    m.add_function(wrap_pyfunction!(finalize, m)?)?;
    m.add_function(wrap_pyfunction!(compare, m)?)?;
    m.add_function(wrap_pyfunction!(cli_main, m)?)?;
    Ok(())
}
