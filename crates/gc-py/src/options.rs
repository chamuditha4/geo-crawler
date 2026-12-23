//! Decorator keyword arguments → builder calls. Unknown or unsupported options raise (never silently ignored).

use crate::convert::{to_py, to_value};
use crate::driver::{cloudflare_mode, user_agent_of, window_size_of};
use crate::errors::kind_of;
use gc_core::{Browser, CacheMode, Format, OutputSpec, ProxySource, Requests, Task};
use gc_utils::ErrorKind;
use pyo3::exceptions::{PyNotImplementedError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyAny, PyDict};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Browser,
    Request,
    Task,
}

/// The builder methods the three scrapers share.
pub trait Common: Sized {
    fn parallel(self, n: usize) -> Self;
    fn parallel_fn(self, f: impl Fn(&Value) -> usize + Send + Sync + 'static) -> Self;
    fn data(self, v: Value) -> Self;
    fn data_fn(self, f: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Self;
    fn metadata(self, v: Value) -> Self;
    fn cache(self, m: CacheMode) -> Self;
    fn expires_in(self, d: Duration) -> Self;
    fn beep(self, b: bool) -> Self;
    fn close_on_crash(self, b: bool) -> Self;
    fn no_output(self) -> Self;
    fn output_default(self) -> Self;
    fn output_name(self, n: String) -> Self;
    fn output_fn(self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Self;
    fn output_formats(self, f: Vec<Format>) -> Self;
    fn raise_exception(self, b: bool) -> Self;
    fn must_raise_exceptions(self, k: Vec<ErrorKind>) -> Self;
    fn max_retry(self, n: usize) -> Self;
    fn retry_wait(self, d: Duration) -> Self;
    fn create_error_logs(self, b: bool) -> Self;
    fn timeout(self, d: Duration) -> Self;
}

macro_rules! common {
    ($t:ty, $o:ty, |$s:ident, $f:ident| $data_fn:expr) => {
        impl Common for $t {
            fn parallel(self, n: usize) -> Self {
                <$t>::parallel(self, n)
            }
            fn parallel_fn(self, f: impl Fn(&Value) -> usize + Send + Sync + 'static) -> Self {
                <$t>::parallel_fn(self, f)
            }
            fn data(self, v: Value) -> Self {
                <$t>::data(self, v)
            }
            fn data_fn(self, $f: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Self {
                let $s = self;
                $data_fn
            }
            fn metadata(self, v: Value) -> Self {
                <$t>::metadata(self, v)
            }
            fn cache(self, m: CacheMode) -> Self {
                <$t>::cache(self, m)
            }
            fn expires_in(self, d: Duration) -> Self {
                <$t>::expires_in(self, d)
            }
            fn beep(self, b: bool) -> Self {
                <$t>::beep(self, b)
            }
            fn close_on_crash(self, b: bool) -> Self {
                <$t>::close_on_crash(self, b)
            }
            fn no_output(self) -> Self {
                <$t>::no_output(self)
            }
            fn output_default(self) -> Self {
                <$t>::output(self, OutputSpec::Default)
            }
            fn output_name(self, n: String) -> Self {
                <$t>::output_name(self, n)
            }
            fn output_fn(self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Self {
                <$t>::output_fn(self, f)
            }
            fn output_formats(self, f: Vec<Format>) -> Self {
                <$t>::output_formats(self, f)
            }
            fn raise_exception(self, b: bool) -> Self {
                <$t>::raise_exception(self, b)
            }
            fn must_raise_exceptions(self, k: Vec<ErrorKind>) -> Self {
                <$t>::must_raise_exceptions(self, k)
            }
            fn max_retry(self, n: usize) -> Self {
                <$t>::max_retry(self, n)
            }
            fn retry_wait(self, d: Duration) -> Self {
                <$t>::retry_wait(self, d)
            }
            fn create_error_logs(self, b: bool) -> Self {
                <$t>::create_error_logs(self, b)
            }
            fn timeout(self, d: Duration) -> Self {
                <$t>::timeout(self, d)
            }
        }
    };
}
common!(Browser, gc_core::BrowserOptions, |s, f| s
    .configure(|o| o.data_fn(f)));
common!(Requests, gc_core::RequestsOptions, |s, f| s
    .configure(|o| o.data_fn(f)));
common!(Task, gc_core::TaskOptions, |s, f| Task::data_fn(s, f));

fn secs(o: &Bound<'_, PyAny>) -> PyResult<Duration> {
    let f: f64 = o.extract()?;
    if f < 0.0 || !f.is_finite() {
        return Err(PyValueError::new_err(
            "durations must be non-negative numbers of seconds",
        ));
    }
    Ok(Duration::from_secs_f64(f))
}

fn is_callable(o: &Bound<'_, PyAny>) -> bool {
    o.is_callable()
}

/// Call a Python function with `data` and convert the result; on any Python error print it and use `fallback`.
fn call_with<T>(
    f: &Arc<Py<PyAny>>,
    v: &Value,
    conv: impl FnOnce(&Bound<'_, PyAny>) -> PyResult<T>,
    fallback: T,
) -> T {
    Python::attach(|py| {
        let r = to_py(py, v)
            .and_then(|a| f.call1(py, (a,)))
            .and_then(|r| conv(r.bind(py)));
        match r {
            Ok(x) => x,
            Err(e) => {
                e.print(py);
                fallback
            }
        }
    })
}

fn formats(o: &Bound<'_, PyAny>) -> PyResult<Vec<Format>> {
    let items: Vec<String> = if let Ok(s) = o.extract::<String>() {
        vec![s]
    } else {
        o.try_iter()?
            .map(|i| i?.extract::<String>())
            .collect::<PyResult<_>>()?
    };
    items
        .iter()
        .map(|s| match s.to_ascii_uppercase().as_str() {
            "JSON" => Ok(Format::Json),
            "CSV" => Ok(Format::Csv),
            "EXCEL" | "XLSX" => Ok(Format::Excel),
            other => Err(PyValueError::new_err(format!(
                "unknown output format {other:?}"
            ))),
        })
        .collect()
}

fn kinds(o: &Bound<'_, PyAny>) -> PyResult<Vec<ErrorKind>> {
    o.try_iter()?
        .map(|i| {
            let i = i?;
            let name: String = match i.extract::<String>() {
                Ok(s) => s,
                Err(_) => i.getattr("__name__")?.extract()?,
            };
            kind_of(&name).ok_or_else(|| {
                PyValueError::new_err(format!(
                    "must_raise_exceptions: {name} is not a geocrawler exception class"
                ))
            })
        })
        .collect()
}

/// Options shared by `browser`, `request` and `task`. Returns `Ok(None)` when the key is not a common one.
fn apply_common<S: Common>(s: S, key: &str, v: &Bound<'_, PyAny>) -> PyResult<Result<S, S>> {
    Ok(Ok(match key {
        "parallel" => {
            if is_callable(v) {
                let f = Arc::new(v.clone().unbind());
                s.parallel_fn(move |d| call_with(&f, d, |r| r.extract::<usize>(), 1))
            } else if v.is_none() {
                s
            } else {
                s.parallel(v.extract::<usize>()?)
            }
        }
        "data" => {
            if is_callable(v) {
                let f = Arc::new(v.clone().unbind());
                s.data_fn(move |d| call_with(&f, d, to_value, Value::Null))
            } else {
                s.data(to_value(v)?)
            }
        }
        "metadata" => s.metadata(to_value(v)?),
        "cache" => {
            if let Ok(b) = v.extract::<bool>() {
                s.cache(b.into())
            } else if v.extract::<String>().is_ok_and(|x| x == "REFRESH") {
                s.cache(CacheMode::Refresh)
            } else {
                return Err(PyValueError::new_err(
                    "cache must be True, False or \"REFRESH\"",
                ));
            }
        }
        "expires_in" => s.expires_in(secs(v)?),
        "beep" => s.beep(v.extract()?),
        "close_on_crash" => s.close_on_crash(v.extract()?),
        "output" => {
            if v.is_none() {
                s.no_output()
            } else if let Ok(n) = v.extract::<String>() {
                if n == "default" {
                    s.output_default()
                } else {
                    s.output_name(n)
                }
            } else if is_callable(v) {
                let f = Arc::new(v.clone().unbind());
                s.output_fn(move |data, result| {
                    Python::attach(|py| {
                        let r = (|| f.call1(py, (to_py(py, data)?, to_py(py, result)?)))();
                        if let Err(e) = r {
                            e.print(py);
                        }
                    })
                })
            } else {
                return Err(PyTypeError::new_err(
                    "output must be None, \"default\", a filename or a function(data, result)",
                ));
            }
        }
        "output_formats" => s.output_formats(formats(v)?),
        "raise_exception" => s.raise_exception(v.extract()?),
        "must_raise_exceptions" => s.must_raise_exceptions(kinds(v)?),
        "max_retry" => s.max_retry(v.extract()?),
        "retry_wait" => s.retry_wait(secs(v)?),
        "create_error_logs" => s.create_error_logs(v.extract()?),
        "timeout" => s.timeout(secs(v)?),
        _ => return Ok(Err(s)),
    }))
}

fn unsupported(key: &str) -> PyErr {
    match key {
        "cache_storage" | "create_driver" => PyNotImplementedError::new_err(format!(
            "the `{key}` option is not available in the Python bindings yet (see PROGRESS.md)"
        )),
        _ => PyTypeError::new_err(format!("unexpected option `{key}`")),
    }
}

fn proxy_source(v: &Bound<'_, PyAny>) -> PyResult<ProxySource> {
    if v.is_none() {
        return Ok(ProxySource::None);
    }
    if let Ok(s) = v.extract::<String>() {
        return Ok(ProxySource::single(s));
    }
    if is_callable(v) {
        let f = Arc::new(v.clone().unbind());
        return Ok(ProxySource::from_fn(move |d| {
            call_with(
                &f,
                d,
                |r| {
                    if r.is_none() {
                        Ok(None)
                    } else {
                        r.extract::<String>().map(Some)
                    }
                },
                None,
            )
        }));
    }
    Ok(ProxySource::list(
        v.try_iter()?
            .map(|i| i?.extract::<String>())
            .collect::<PyResult<Vec<_>>>()?,
    ))
}

pub fn browser(mut b: Browser, opts: &Bound<'_, PyDict>) -> PyResult<Browser> {
    for (k, v) in opts.iter() {
        let key: String = k.extract()?;
        b = match apply_common(b, &key, &v)? {
            Ok(b) => b,
            Err(b) => browser_only(b, &key, &v)?,
        };
    }
    Ok(b)
}

fn browser_only(b: Browser, key: &str, v: &Bound<'_, PyAny>) -> PyResult<Browser> {
    // `x`, `x_fn` pairs: a plain value or `fn(data)`.
    macro_rules! dynamic {
        ($set:ident, $set_fn:ident, $conv:expr, $fallback:expr) => {{
            if is_callable(v) {
                let f = Arc::new(v.clone().unbind());
                b.configure(move |o| o.$set_fn(move |d| call_with(&f, d, |r| $conv(r), $fallback)))
            } else {
                let x = $conv(v)?;
                b.configure(move |o| o.$set(x))
            }
        }};
    }
    Ok(match key {
        "headless" => dynamic!(
            headless,
            headless_fn,
            |r: &Bound<'_, PyAny>| r.extract::<bool>(),
            false
        ),
        "window_size" => dynamic!(
            window_size,
            window_size_fn,
            window_size_of,
            gc_driver::WindowSize::Real
        ),
        "user_agent" => dynamic!(
            user_agent,
            user_agent_fn,
            |r: &Bound<'_, PyAny>| r.extract::<String>().map(|s| user_agent_of(&s)),
            gc_driver::UserAgent::Real
        ),
        "lang" => dynamic!(
            lang,
            lang_fn,
            |r: &Bound<'_, PyAny>| r.extract::<String>(),
            String::new()
        ),
        "profile" => dynamic!(
            profile,
            profile_fn,
            |r: &Bound<'_, PyAny>| r.extract::<String>(),
            String::new()
        ),
        "add_arguments" => dynamic!(
            add_arguments,
            add_arguments_fn,
            |r: &Bound<'_, PyAny>| r.extract::<Vec<String>>(),
            vec![]
        ),
        "extensions" => dynamic!(
            extensions,
            extensions_fn,
            |r: &Bound<'_, PyAny>| r.extract::<Vec<String>>(),
            vec![]
        ),
        "proxy" => {
            let p = proxy_source(v)?;
            b.configure(move |o| o.proxy(p))
        }
        "block_images" => b.configure(|o| o.block_images(v.extract().unwrap_or(false))),
        "block_images_and_css" => {
            b.configure(|o| o.block_images_and_css(v.extract().unwrap_or(false)))
        }
        "tiny_profile" => b.configure(|o| o.tiny_profile(v.extract().unwrap_or(false))),
        "wait_for_complete_page_load" => {
            b.configure(|o| o.wait_for_complete_page_load(v.extract().unwrap_or(true)))
        }
        "remove_default_browser_check_argument" => {
            b.configure(|o| o.remove_default_browser_check_argument(v.extract().unwrap_or(false)))
        }
        "chrome_executable_path" => {
            let p: String = v.extract()?;
            b.configure(move |o| o.chrome_executable_path(p))
        }
        "enable_xvfb_virtual_display" => {
            b.configure(|o| o.enable_xvfb_virtual_display(v.extract().unwrap_or(false)))
        }
        "reuse_driver" => b.configure(|o| o.reuse_driver(v.extract().unwrap_or(false))),
        "host" => {
            let h: String = v.extract()?;
            b.configure(move |o| o.host(h))
        }
        "port" => {
            let p: u16 = v.extract()?;
            b.configure(move |o| o.port(p))
        }
        "geo_sync" => b.configure(|o| o.geo_sync(v.extract().unwrap_or(true))),
        "human_mode" => b.configure(|o| o.human_mode(v.extract().unwrap_or(false))),
        "show_cursor" => b.configure(|o| o.show_cursor(v.extract().unwrap_or(true))),
        "cloudflare" => {
            let m = cloudflare_mode(v)?;
            b.configure(move |o| o.cloudflare(m))
        }
        "webrtc" => {
            let s: String = v.extract()?;
            let w = match s.to_ascii_lowercase().as_str() {
                "default" => gc_core::WebRtcPolicy::Default,
                "proxy_only" => gc_core::WebRtcPolicy::ProxyOnly,
                "public_only" => gc_core::WebRtcPolicy::PublicOnly,
                "disabled" => gc_core::WebRtcPolicy::Disabled,
                other => {
                    return Err(PyValueError::new_err(format!(
                        "unknown webrtc policy {other:?}"
                    )))
                }
            };
            b.configure(move |o| o.webrtc(w))
        }
        _ => return Err(unsupported(key)),
    })
}

pub fn requests(mut r: Requests, opts: &Bound<'_, PyDict>) -> PyResult<Requests> {
    for (k, v) in opts.iter() {
        let key: String = k.extract()?;
        r = match apply_common(r, &key, &v)? {
            Ok(r) => r,
            Err(r) => match key.as_str() {
                "proxy" => r.proxy(proxy_source(&v)?),
                "user_agent" => {
                    if is_callable(&v) {
                        let f = Arc::new(v.clone().unbind());
                        r.user_agent_fn(move |d| {
                            call_with(&f, d, |x| x.extract::<String>(), String::new())
                        })
                    } else {
                        r.user_agent(v.extract::<String>()?)
                    }
                }
                "use_stealth" => {
                    println!("Warning: the use_stealth option is deprecated and has no effect. The Request class is always stealthy now.");
                    r
                }
                _ => return Err(unsupported(&key)),
            },
        };
    }
    Ok(r)
}

pub fn task(mut t: Task, opts: &Bound<'_, PyDict>) -> PyResult<Task> {
    for (k, v) in opts.iter() {
        let key: String = k.extract()?;
        t = match apply_common(t, &key, &v)? {
            Ok(t) => t,
            Err(_) => return Err(unsupported(&key)),
        };
    }
    Ok(t)
}
