//! Python: `Request` (what `@request` functions receive) and its `Response`.

use crate::convert::{to_py, to_value, Json};
use crate::errors::err;
use gc_request::{BrowserKind, Os, Request, Response};
use geocrawler::blocking::block_on;
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};
use serde_json::Value;

/// Python: `requests.Response`.
#[pyclass(name = "Response", module = "geocrawler")]
pub struct PyResponse(pub Response);

#[pymethods]
impl PyResponse {
    #[getter]
    fn status_code(&self) -> u16 {
        self.0.status_code
    }
    #[getter]
    fn url(&self) -> String {
        self.0.url.clone()
    }
    #[getter]
    fn ok(&self) -> bool {
        self.0.ok()
    }
    #[getter]
    fn reason(&self) -> String {
        self.0.reason()
    }
    #[getter]
    fn text(&self) -> String {
        self.0.text()
    }
    #[getter]
    fn content<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, self.0.content())
    }
    #[getter]
    fn encoding(&self) -> String {
        self.0.encoding()
    }
    #[getter]
    fn headers<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        for (k, v) in self.0.headers.iter() {
            d.set_item(
                k.as_str(),
                String::from_utf8_lossy(v.as_bytes()).to_string(),
            )?;
        }
        Ok(d)
    }
    #[getter]
    fn cookies<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        for (k, v) in self.0.cookies() {
            d.set_item(k, v)?;
        }
        Ok(d)
    }
    fn json(&self) -> PyResult<Json> {
        self.0.json_value().map(Json).map_err(err)
    }
    fn raise_for_status(&self) -> PyResult<()> {
        self.0.raise_for_status().map_err(err)
    }
    fn __repr__(&self) -> String {
        format!("<Response [{}]>", self.0.status_code)
    }
}

/// Python: `Request`.
#[pyclass(name = "Request", module = "geocrawler")]
#[derive(Clone)]
pub struct PyRequest(Request);

impl PyRequest {
    pub fn wrap(r: Request) -> Self {
        PyRequest(r)
    }

    #[allow(clippy::too_many_arguments)]
    fn call(
        &self,
        py: Python<'_>,
        method: &str,
        url: String,
        kw: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<PyResponse> {
        let mut c = match method {
            "get" => self.0.get(&url),
            "post" => self.0.post(&url),
            "put" => self.0.put(&url),
            "patch" => self.0.patch(&url),
            "delete" => self.0.delete(&url),
            "head" => self.0.head(&url),
            "options" => self.0.options(&url),
            _ => unreachable!(),
        };
        if let Some(kw) = kw {
            for (k, v) in kw.iter() {
                let key: String = k.extract()?;
                if v.is_none() {
                    continue;
                }
                c = match key.as_str() {
                    "params" => match to_value(&v)? {
                        Value::Object(m) => c.params(m.into_iter().map(|(k, v)| (k, scalar(&v)))),
                        _ => return Err(PyTypeError::new_err("params must be a dict")),
                    },
                    "headers" => match to_value(&v)? {
                        Value::Object(m) => {
                            m.into_iter().fold(c, |c, (k, v)| c.header(k, scalar(&v)))
                        }
                        _ => return Err(PyTypeError::new_err("headers must be a dict")),
                    },
                    "cookies" => match to_value(&v)? {
                        Value::Object(m) => {
                            m.into_iter().fold(c, |c, (k, v)| c.cookie(k, scalar(&v)))
                        }
                        _ => return Err(PyTypeError::new_err("cookies must be a dict")),
                    },
                    "json" => c.json(&to_value(&v)?),
                    "data" => {
                        if let Ok(b) = v.extract::<Vec<u8>>() {
                            c.body(b)
                        } else if let Ok(s) = v.extract::<String>() {
                            c.body(s)
                        } else {
                            match to_value(&v)? {
                                Value::Object(m) => {
                                    c.form(m.into_iter().map(|(k, v)| (k, scalar(&v))))
                                }
                                _ => {
                                    return Err(PyTypeError::new_err(
                                        "data must be a dict, str or bytes",
                                    ))
                                }
                            }
                        }
                    }
                    "timeout" => c.timeout(v.extract()?),
                    "allow_redirects" => c.allow_redirects(v.extract()?),
                    "verify" => c.verify(v.extract()?),
                    "referer" => c.referer(v.extract::<String>()?),
                    "browser" => {
                        c.browser(match v.extract::<String>()?.to_ascii_lowercase().as_str() {
                            "chrome" => BrowserKind::Chrome,
                            "firefox" => BrowserKind::Firefox,
                            o => {
                                return Err(PyValueError::new_err(format!("unknown browser {o:?}")))
                            }
                        })
                    }
                    "os" => c.os(match v.extract::<String>()?.to_ascii_lowercase().as_str() {
                        "windows" => Os::Windows,
                        "mac" | "macos" => Os::Mac,
                        "linux" => Os::Linux,
                        o => return Err(PyValueError::new_err(format!("unknown os {o:?}"))),
                    }),
                    "user_agent" => c.user_agent(v.extract::<String>()?),
                    "proxy" => c.proxy(v.extract::<String>()?),
                    other => {
                        return Err(PyTypeError::new_err(format!(
                            "unexpected request option `{other}`"
                        )))
                    }
                };
            }
        }
        py.detach(|| block_on(c.send()))
            .map(PyResponse)
            .map_err(err)
    }
}

fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

macro_rules! verbs {
    ($($name:ident),*) => {
        #[pymethods]
        impl PyRequest {
            $( #[pyo3(signature = (url, **kwargs))]
               fn $name(&self, py: Python<'_>, url: String, kwargs: Option<&Bound<'_, PyDict>>) -> PyResult<PyResponse> {
                   self.call(py, stringify!($name), url, kwargs)
               } )*
        }
    };
}
verbs!(get, post, put, patch, delete, head, options);

#[pymethods]
impl PyRequest {
    #[new]
    #[pyo3(signature = (proxy=None, user_agent=None))]
    fn new(proxy: Option<String>, user_agent: Option<String>) -> Self {
        PyRequest(Request::with(proxy, user_agent))
    }
}

#[allow(dead_code)]
fn _u(py: Python<'_>, v: &Value) -> PyResult<()> {
    to_py(py, v).map(|_| ())
}
