//! Python bindings. The `pltxfile` package wraps these and turns the bytes into numpy arrays.
#![allow(clippy::type_complexity)]

use pltx::{Kind, Reader, Source};
use pyo3::exceptions::{PyKeyError, PyOSError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList};

fn err(e: std::io::Error) -> PyErr {
    match e.kind() {
        std::io::ErrorKind::InvalidData => PyValueError::new_err(e.to_string()),
        _ => PyOSError::new_err(e.to_string()),
    }
}

#[pyclass(module = "pltxfile._pltxfile")]
struct File {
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
        let warn = |m: &str| eprintln!("pltx warning: {m}");
        py.detach(move || {
            let src = pltx::remote::open_any(&location)?;
            Reader::open_with(
                src,
                &pltx::Options {
                    warn: &warn,
                    ..Default::default()
                },
            )
        })
        .map(|r| File { r })
        .map_err(err)
    }

    fn channels<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        let list = PyList::empty(py);
        for c in self.r.channels() {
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
            d.set_item(
                "enum",
                c.labels
                    .iter()
                    .map(|(v, s)| (*v, s.clone()))
                    .collect::<Vec<_>>(),
            )?;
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

    /// Times and values of one channel as little-endian bytes: 8 per time, 8 per number or 72 per CAN frame.
    #[pyo3(signature = (name, start=None, end=None))]
    fn read_raw<'py>(
        &self,
        py: Python<'py>,
        name: &str,
        start: Option<f64>,
        end: Option<f64>,
    ) -> PyResult<(Bound<'py, PyBytes>, Bound<'py, PyBytes>, &'static str)> {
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
        Ok((PyBytes::new(py, &t), PyBytes::new(py, &v), kind))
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
            pltx::Stats {
                count: 0,
                non_finite: 0,
                min: None,
                max: None,
                mean: None,
            }
        };
        let d = PyDict::new(py);
        d.set_item("count", s.count)?;
        d.set_item("non_finite", s.non_finite)?;
        d.set_item("min", s.min)?;
        d.set_item("max", s.max)?;
        d.set_item("mean", s.mean)?;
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
    Ok(d)
}

/// Finalize a local file. Returns a dict describing what changed.
#[pyfunction]
#[pyo3(signature = (path, dry_run=false))]
fn finalize<'py>(
    py: Python<'py>,
    path: std::path::PathBuf,
    dry_run: bool,
) -> PyResult<Bound<'py, PyDict>> {
    let f = py
        .detach(move || pltx::finalize(&path, dry_run))
        .map_err(err)?;
    let d = PyDict::new(py);
    d.set_item("already_finalized", f.already)?;
    d.set_item("dropped_bytes", f.dropped)?;
    d.set_item("segments", f.segments)?;
    d.set_item("directory_copy", f.directory_copy)?;
    d.set_item("size", f.size)?;
    Ok(d)
}

/// Run the `pltx` command with these arguments. Returns the exit code.
#[pyfunction]
fn cli_main(py: Python<'_>, argv: Vec<String>) -> i32 {
    py.detach(move || pltx::cli::run(argv.into_iter().map(Into::into).collect()))
}

#[pymodule]
fn _pltxfile(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<File>()?;
    m.add_function(wrap_pyfunction!(verify, m)?)?;
    m.add_function(wrap_pyfunction!(finalize, m)?)?;
    m.add_function(wrap_pyfunction!(cli_main, m)?)?;
    Ok(())
}
