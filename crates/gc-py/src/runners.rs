//! The decorated scraper object: `Scraper(kind, func, name, options, with_metadata)`; the Python layer calls `run`.

use crate::convert::{to_py, to_value};
use crate::driver::PyDriver;
use crate::errors::err;
use crate::options::{self, Kind};
use gc_core::TaskOutput;
use gc_utils::Error;
use geocrawler::blocking as b;
use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use serde_json::Value;
use std::sync::{Arc, Mutex};

/// Python: `DontCache(result)` — return it from a scraper to avoid caching that result.
#[pyclass(name = "DontCache", module = "geocrawler")]
pub struct PyDontCache {
    #[pyo3(get)]
    data: Py<PyAny>,
}

#[pymethods]
impl PyDontCache {
    #[new]
    fn new(data: Py<PyAny>) -> Self {
        PyDontCache { data }
    }
}

/// The Python error of the last failing call, so `raise_exception=True` re-raises the user's own exception.
type Stash = Arc<Mutex<Option<PyErr>>>;

/// Call the user's function and turn the outcome into a `TaskOutput`.
fn invoke(
    func: &Py<PyAny>,
    args: impl FnOnce(Python<'_>) -> PyResult<Vec<Py<PyAny>>>,
    stash: &Stash,
) -> gc_utils::Result<TaskOutput> {
    Python::attach(|py| {
        let run = || -> PyResult<TaskOutput> {
            let a = args(py)?;
            let tuple = pyo3::types::PyTuple::new(py, a)?;
            let r = func.call1(py, tuple)?;
            let r = r.bind(py);
            if let Ok(dc) = r.cast::<PyDontCache>() {
                return Ok(TaskOutput {
                    value: to_value(dc.borrow().data.bind(py))?,
                    dont_cache: true,
                });
            }
            Ok(TaskOutput {
                value: to_value(r)?,
                dont_cache: false,
            })
        };
        run().map_err(|e| {
            let msg = format!(
                "{}: {}",
                e.get_type(py)
                    .name()
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
                e.value(py)
            );
            *stash.lock().unwrap() = Some(e);
            Error::Custom(msg)
        })
    })
}

enum Inner {
    Browser(b::Browser),
    Request(b::Requests),
    Task(b::Task),
}

#[pyclass(name = "Scraper", module = "geocrawler")]
pub struct PyScraper {
    inner: Inner,
    stash: Stash,
}

fn kind_of(s: &str) -> PyResult<Kind> {
    match s {
        "browser" => Ok(Kind::Browser),
        "request" => Ok(Kind::Request),
        "task" => Ok(Kind::Task),
        o => Err(PyTypeError::new_err(format!("unknown scraper kind {o:?}"))),
    }
}

#[pymethods]
impl PyScraper {
    #[new]
    #[pyo3(signature = (kind, func, name, options, with_metadata=false))]
    fn new(
        kind: &str,
        func: Py<PyAny>,
        name: String,
        options: &Bound<'_, PyDict>,
        with_metadata: bool,
    ) -> PyResult<Self> {
        let stash: Stash = Arc::default();
        let func = Arc::new(func);
        let st = stash.clone();
        let inner = match kind_of(kind)? {
            Kind::Browser => {
                let b = if with_metadata {
                    b::Browser::named_with_metadata(
                        name,
                        move |d: &b::Driver, data: Value, meta: Value| {
                            invoke(
                                &func,
                                |py| {
                                    Ok(vec![
                                        Py::new(py, PyDriver::wrap(d.clone()))?.into_any(),
                                        to_py(py, &data)?.unbind(),
                                        to_py(py, &meta)?.unbind(),
                                    ])
                                },
                                &st,
                            )
                        },
                    )
                } else {
                    b::Browser::named(name, move |d: &b::Driver, data: Value| {
                        invoke(
                            &func,
                            |py| {
                                Ok(vec![
                                    Py::new(py, PyDriver::wrap(d.clone()))?.into_any(),
                                    to_py(py, &data)?.unbind(),
                                ])
                            },
                            &st,
                        )
                    })
                };
                Inner::Browser(b::Browser(options::browser(b.0, options)?))
            }
            Kind::Request => {
                let r = if with_metadata {
                    b::Requests::named_with_metadata(
                        name,
                        move |req: gc_request::Request, data: Value, meta: Value| {
                            invoke(
                                &func,
                                |py| {
                                    Ok(vec![
                                        Py::new(py, crate::request::PyRequest::wrap(req))?
                                            .into_any(),
                                        to_py(py, &data)?.unbind(),
                                        to_py(py, &meta)?.unbind(),
                                    ])
                                },
                                &st,
                            )
                        },
                    )
                } else {
                    b::Requests::named(name, move |req: gc_request::Request, data: Value| {
                        invoke(
                            &func,
                            |py| {
                                Ok(vec![
                                    Py::new(py, crate::request::PyRequest::wrap(req))?.into_any(),
                                    to_py(py, &data)?.unbind(),
                                ])
                            },
                            &st,
                        )
                    })
                };
                Inner::Request(b::Requests(options::requests(r.0, options)?))
            }
            Kind::Task => {
                let t = if with_metadata {
                    b::Task::named_with_metadata(name, move |data: Value, meta: Value| {
                        invoke(
                            &func,
                            |py| Ok(vec![to_py(py, &data)?.unbind(), to_py(py, &meta)?.unbind()]),
                            &st,
                        )
                    })
                } else {
                    b::Task::named(name, move |data: Value| {
                        invoke(&func, |py| Ok(vec![to_py(py, &data)?.unbind()]), &st)
                    })
                };
                Inner::Task(b::Task(options::task(t.0, options)?))
            }
        };
        Ok(PyScraper { inner, stash })
    }

    /// Run with `data` (`has_data=False` → the `data` option / `None`, like calling the decorated function with no
    /// arguments). Returns the result converted back to Python.
    #[pyo3(signature = (data=None, has_data=true))]
    fn run<'py>(
        &self,
        py: Python<'py>,
        data: Option<&Bound<'py, PyAny>>,
        has_data: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let d = match (has_data, data) {
            (true, Some(d)) => Some(to_value(d)?),
            _ => None,
        };
        self.stash.lock().unwrap().take();
        let r = py.detach(|| match (&self.inner, d) {
            (Inner::Browser(s), Some(d)) => s.run(d),
            (Inner::Browser(s), None) => s.run_default_data(),
            (Inner::Request(s), Some(d)) => s.run(d),
            (Inner::Request(s), None) => s.run_default_data(),
            (Inner::Task(s), Some(d)) => s.run(d),
            (Inner::Task(s), None) => s.run_default_data(),
        });
        match r {
            Ok(v) => to_py(py, &v),
            Err(e) => match self.stash.lock().unwrap().take() {
                Some(py_err) if matches!(e, Error::Custom(_)) => Err(py_err),
                _ => Err(err(e)),
            },
        }
    }

    /// Python: `scraper.close()` — closes pooled drivers (`reuse_driver=True`).
    fn close(&self, py: Python<'_>) {
        py.detach(|| match &self.inner {
            Inner::Browser(s) => s.close(),
            Inner::Request(s) => s.close(),
            Inner::Task(s) => s.close(),
        })
    }
}
