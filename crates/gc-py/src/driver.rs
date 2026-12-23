#![allow(clippy::too_many_arguments, clippy::unit_arg)] // wrappers mirror Python signatures (many keyword args)
//! `Driver`, `Element`, `driver.requests`, `driver.local_storage` — the Python-facing wrappers over the blocking facade.
//! Every call releases the GIL while Chrome works (`py.detach`), so other Python threads keep running.

use crate::convert::{to_py, to_value, Json};
use crate::errors::err;
use gc_driver::cloudflare::CloudflareMode;
use gc_driver::driver::GetOptions;
use gc_driver::{DriverConfig, SelectBy, UserAgent, WindowSize};
use geocrawler::blocking as b;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyAny, PyDict, PyList};
use serde_json::{Map, Value};

/// `wait` defaults: Python `Wait.SHORT`.
const SHORT: Option<f64> = Some(4.0);

/// Accepts a `str` or a list of `str` (selector lists, `option` values, expected urls).
fn str_or_list(o: &Bound<'_, PyAny>) -> PyResult<Vec<String>> {
    if let Ok(s) = o.extract::<String>() {
        return Ok(vec![s]);
    }
    o.try_iter()?.map(|i| i?.extract::<String>()).collect()
}

fn int_or_list(o: &Bound<'_, PyAny>) -> PyResult<Vec<usize>> {
    if let Ok(i) = o.extract::<usize>() {
        return Ok(vec![i]);
    }
    o.try_iter()?.map(|i| i?.extract::<usize>()).collect()
}

/// `bypass_cloudflare=True/False` or a mode name.
pub fn cloudflare_mode(o: &Bound<'_, PyAny>) -> PyResult<CloudflareMode> {
    if let Ok(b) = o.extract::<bool>() {
        return Ok(b.into());
    }
    let s: String = o.extract()?;
    Ok(match s.to_ascii_lowercase().as_str() {
        "off" => CloudflareMode::Off,
        "auto" => CloudflareMode::Auto,
        "full_page_only" => CloudflareMode::FullPageOnly,
        "widget_only" => CloudflareMode::WidgetOnly,
        "manual" => CloudflareMode::Manual,
        "auto_then_manual" => CloudflareMode::AutoThenManual,
        s if s.starts_with("wait_only") => {
            let secs = s
                .split(':')
                .nth(1)
                .and_then(|n| n.parse::<f64>().ok())
                .unwrap_or(30.0);
            CloudflareMode::WaitOnly {
                timeout: std::time::Duration::from_secs_f64(secs),
            }
        }
        other => {
            return Err(PyValueError::new_err(format!(
                "unknown cloudflare mode {other:?}"
            )))
        }
    })
}

fn get_options(
    bypass: Option<&Bound<'_, PyAny>>,
    js: Option<String>,
    wait: Option<f64>,
    timeout: f64,
) -> PyResult<GetOptions> {
    let bypass_cloudflare = match bypass {
        Some(b) => Some(cloudflare_mode(b)?),
        None => None,
    };
    Ok(GetOptions {
        bypass_cloudflare,
        js_to_run_before_new_document: js,
        wait,
        timeout,
    })
}

/// One method of a wrapper class: GIL released around `body`, errors mapped to the Python exception classes.
macro_rules! methods {
    ($cls:ident, $this:ident; $( $(#[$m:meta])* fn $name:ident ( $($arg:ident : $ty:ty),* ) -> $ret:ty = $body:expr; )*) => {
        #[pymethods]
        impl $cls {
            $( $(#[$m])*
               fn $name(&self, py: Python<'_>, $($arg: $ty),*) -> PyResult<$ret> {
                   let $this = &self.0;
                   py.detach(|| $body).map_err(err)
               } )*
        }
    };
}

// ------------------------------------------------------------------ Element

/// Python: `Element` (and `IframeElement`).
#[pyclass(name = "Element", module = "geocrawler", from_py_object)]
#[derive(Clone)]
pub struct PyElement(pub b::Element);

fn els(v: Vec<b::Element>) -> Vec<PyElement> {
    v.into_iter().map(PyElement).collect()
}
fn el(v: Option<b::Element>) -> Option<PyElement> {
    v.map(PyElement)
}

methods! { PyElement, e;
    #[pyo3(signature = (selector, wait=SHORT))]
    fn select(selector: String, wait: Option<f64>) -> Option<PyElement> = e.select(&selector, wait).map(el);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn select_all(selector: String, wait: Option<f64>) -> Vec<PyElement> = e.select_all(&selector, wait).map(els);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn select_iframe(selector: String, wait: Option<f64>) -> Option<PyElement> = e.select_iframe(&selector, wait).map(el);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn count(selector: String, wait: Option<f64>) -> usize = e.count(&selector, wait);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn wait_for_element(selector: String, wait: Option<f64>) -> PyElement = e.wait_for_element(&selector, wait).map(PyElement);
    #[pyo3(signature = (selector, wait=None))]
    fn is_element_present(selector: String, wait: Option<f64>) -> bool = e.is_element_present(&selector, wait);
    #[pyo3(signature = (link_regex=None, wait=SHORT))]
    fn get_iframe_by_link(link_regex: Option<String>, wait: Option<f64>) -> Option<PyElement> = e.get_iframe_by_link(link_regex.as_deref(), wait).map(el);
    #[pyo3(signature = (wait=SHORT))]
    fn get_shadow_root(wait: Option<f64>) -> Option<PyElement> = e.get_shadow_root(wait).map(el);
    fn html() -> String = e.html();
    #[pyo3(signature = (attribute))]
    fn get_attribute(attribute: String) -> Option<String> = e.get_attribute(&attribute);
    fn parent() -> Option<PyElement> = e.parent().map(el);
    fn children() -> Vec<PyElement> = e.children().map(els);
    fn all_parents() -> Vec<PyElement> = e.all_parents().map(els);
    fn get_parent_which_is(tag_name: String) -> Option<PyElement> = e.get_parent_which_is(&tag_name).map(el);
    #[pyo3(signature = (selector=None, wait=SHORT, skip_move=false))]
    fn click(selector: Option<String>, wait: Option<f64>, skip_move: bool) -> () = match selector {
        Some(s) => e.wait_for_element(&s, wait).and_then(|x| x.click_with(skip_move)),
        None => e.click_with(skip_move),
    };
    #[pyo3(signature = (x, y, skip_move=false))]
    fn click_at_point(x: f64, y: f64, skip_move: bool) -> () = e.click_at_point(x, y, skip_move);
    #[pyo3(signature = (text, selector=None, wait=SHORT))]
    fn r#type(text: String, selector: Option<String>, wait: Option<f64>) -> () = match selector {
        Some(s) => e.wait_for_element(&s, wait).and_then(|x| x.type_text(&text)),
        None => e.type_text(&text),
    };
    #[pyo3(signature = (selector=None, wait=SHORT))]
    fn clear(selector: Option<String>, wait: Option<f64>) -> () = match selector {
        Some(s) => e.wait_for_element(&s, wait).and_then(|x| x.clear()),
        None => e.clear(),
    };
    fn focus() -> () = e.focus();
    fn set_value(value: String) -> () = e.set_value(&value);
    fn set_text(text: String) -> () = e.set_text(&text);
    fn check_element() -> () = e.check_element();
    fn uncheck_element() -> () = e.uncheck_element();
    fn remove() -> () = e.remove();
    fn scroll_into_view() -> () = e.scroll_into_view();
    #[pyo3(signature = (smooth_scroll=true))]
    fn scroll_to_bottom(smooth_scroll: bool) -> () = e.scroll_to_bottom(smooth_scroll);
    fn can_scroll_further() -> bool = e.can_scroll_further();
    #[pyo3(signature = (by=1000, smooth_scroll=true))]
    fn scroll(by: i64, smooth_scroll: bool) -> () = e.scroll(by, smooth_scroll);
    #[pyo3(signature = (file_path))]
    fn upload_file(file_path: String) -> () = e.upload_file(&file_path);
    #[pyo3(signature = (file_paths))]
    fn upload_multiple_files(file_paths: Vec<String>) -> () = { let r: Vec<&str> = file_paths.iter().map(String::as_str).collect(); e.upload_multiple_files(&r) };
    #[pyo3(signature = (is_jump=false))]
    fn move_mouse_here(is_jump: bool) -> () = e.move_mouse_here(is_jump);
    #[pyo3(signature = (x, y, is_jump=false))]
    fn move_mouse_to_point(x: f64, y: f64, is_jump: bool) -> () = e.move_mouse_to_point(x, y, is_jump);
    fn mouse_press(x: f64, y: f64) -> () = e.mouse_press(x, y);
    fn mouse_release(x: f64, y: f64) -> () = e.mouse_release(x, y);
    #[pyo3(signature = (filename))]
    fn save_screenshot(filename: String) -> String = e.save_screenshot(&filename);
    fn drag_and_drop_to(to: PyElement) -> () = e.drag_and_drop_to(&to.0);
    fn iframe_url() -> String = e.iframe_url();
    #[pyo3(signature = (filename, wait_for_download_completion=true, duration=None))]
    fn download_video(filename: String, wait_for_download_completion: bool, duration: Option<f64>) -> () = b::block_on(e.0.download_video(&filename, wait_for_download_completion, duration));
    fn is_video_downloaded(filename: String) -> bool = e.is_video_downloaded(&filename);
    #[pyo3(signature = (absolute=false))]
    fn get_bounding_rect(absolute: bool) -> Json = e.get_bounding_rect(absolute).map(|r| Json(rect_json(&r)));
}

fn rect_json(r: &gc_driver::Rect) -> Value {
    let mut m = Map::new();
    for (k, v) in [
        ("x", r.x),
        ("y", r.y),
        ("width", r.width),
        ("height", r.height),
        ("left", r.left()),
        ("top", r.top()),
        ("right", r.right()),
        ("bottom", r.bottom()),
    ] {
        m.insert(k.into(), serde_json::json!(v));
    }
    if let Some((ax, ay)) = r.abs_center {
        m.insert("abs_x".into(), serde_json::json!(ax));
        m.insert("abs_y".into(), serde_json::json!(ay));
    }
    Value::Object(m)
}

#[pymethods]
impl PyElement {
    /// Python: `Element.text` (property).
    #[getter]
    fn text(&self, py: Python<'_>) -> PyResult<String> {
        py.detach(|| self.0.text()).map_err(err)
    }
    #[getter]
    fn tag_name(&self) -> String {
        self.0.tag_name()
    }
    /// Python: `Element.attributes` (property): dict of the attributes at the time the element was found.
    #[getter]
    fn attributes<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &Value::Object(self.0.attributes_map()))
    }
    #[getter]
    fn src(&self) -> Option<String> {
        self.0.src()
    }
    #[getter]
    fn href(&self) -> Option<String> {
        self.0.href()
    }
    #[getter]
    fn value(&self, py: Python<'_>) -> PyResult<Json> {
        py.detach(|| self.0.value()).map(Json).map_err(err)
    }
    /// Python: `Element.run_js(script, args=None)`.
    #[pyo3(signature = (script, args=None))]
    fn run_js(
        &self,
        py: Python<'_>,
        script: String,
        args: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Json> {
        let a = args.map(to_value).transpose()?;
        py.detach(|| self.0.run_js(&script, a.as_ref()))
            .map(Json)
            .map_err(err)
    }
    fn __repr__(&self) -> String {
        format!("{:?}", *self.0)
    }
}

#[pymethods]
impl PyElement {
    /// Python: `get_parent_which_satisfies(predicate)` — `predicate(element) -> bool`.
    fn get_parent_which_satisfies(
        &self,
        py: Python<'_>,
        predicate: Py<PyAny>,
    ) -> PyResult<Option<PyElement>> {
        let r = py.detach(|| {
            b::block_on(self.0 .0.get_parent_which_satisfies(|el| {
                Python::attach(|py| {
                    let arg = PyElement(b::Element(el.clone()));
                    predicate
                        .call1(py, (arg,))
                        .and_then(|r| r.extract::<bool>(py))
                        .unwrap_or(false)
                })
            }))
        });
        r.map(|o| o.map(|x| PyElement(b::Element(x)))).map_err(err)
    }
}

// ------------------------------------------------------------------ driver.requests

/// Python: the `requests.Response` returned by `driver.requests.*`.
#[pyclass(name = "PageResponse", module = "geocrawler")]
pub struct PyPageResponse(gc_driver::PageResponse);

#[pymethods]
impl PyPageResponse {
    #[getter]
    fn status_code(&self) -> u16 {
        self.0.status_code
    }
    #[getter]
    fn reason(&self) -> String {
        self.0.reason.clone()
    }
    #[getter]
    fn url(&self) -> String {
        self.0.url.clone()
    }
    #[getter]
    fn text(&self) -> String {
        self.0.text.clone()
    }
    #[getter]
    fn content<'py>(&self, py: Python<'py>) -> Bound<'py, pyo3::types::PyBytes> {
        pyo3::types::PyBytes::new(py, self.0.text.as_bytes())
    }
    #[getter]
    fn ok(&self) -> bool {
        self.0.ok()
    }
    #[getter]
    fn headers<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &Value::Object(self.0.headers.clone()))
    }
    #[getter]
    fn cookies<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &Value::Object(self.0.cookies.clone()))
    }
    fn json(&self, py: Python<'_>) -> PyResult<Json> {
        let _ = py;
        self.0.json().map(Json).map_err(err)
    }
    fn raise_for_status(&self) -> PyResult<()> {
        if self.0.ok() {
            Ok(())
        } else {
            Err(pyo3::exceptions::PyRuntimeError::new_err(format!(
                "{} {} for url: {}",
                self.0.status_code, self.0.reason, self.0.url
            )))
        }
    }
    fn __repr__(&self) -> String {
        format!("<Response [{}]>", self.0.status_code)
    }
}

/// Python: `driver.requests` — `fetch()` inside the page.
#[pyclass(name = "Request", module = "geocrawler.driver")]
pub struct PyPageRequests(b::Driver);

fn opts(
    headers: Option<&Bound<'_, PyAny>>,
    referer: Option<String>,
    timeout: Option<f64>,
) -> PyResult<gc_driver::RequestOpts> {
    let mut o = gc_driver::RequestOpts::default().timeout(timeout);
    if let Some(h) = headers {
        match to_value(h)? {
            Value::Object(m) => o.headers = Some(m),
            _ => {
                return Err(pyo3::exceptions::PyTypeError::new_err(
                    "Headers must be a dictionary.",
                ))
            }
        }
    }
    o.referer = referer;
    Ok(o)
}

#[pymethods]
impl PyPageRequests {
    #[pyo3(signature = (url, headers=None, referer=None, timeout=Some(15.0)))]
    fn get(
        &self,
        py: Python<'_>,
        url: String,
        headers: Option<&Bound<'_, PyAny>>,
        referer: Option<String>,
        timeout: Option<f64>,
    ) -> PyResult<PyPageResponse> {
        let o = opts(headers, referer, timeout)?;
        let r = py
            .detach(|| b::block_on(self.0.requests().get(&url, &o)))
            .map_err(err)?;
        Ok(PyPageResponse(r))
    }
    #[pyo3(signature = (url, data=None, headers=None, referer=None, timeout=Some(15.0)))]
    fn post(
        &self,
        py: Python<'_>,
        url: String,
        data: Option<&Bound<'_, PyAny>>,
        headers: Option<&Bound<'_, PyAny>>,
        referer: Option<String>,
        timeout: Option<f64>,
    ) -> PyResult<PyPageResponse> {
        let o = opts(headers, referer, timeout)?;
        let d = data.map(to_value).transpose()?;
        let r = py
            .detach(|| b::block_on(self.0.requests().post(&url, d.as_ref(), &o)))
            .map_err(err)?;
        Ok(PyPageResponse(r))
    }
    #[pyo3(signature = (urls, headers=None, referer=None, timeout=Some(15.0)))]
    fn get_many(
        &self,
        py: Python<'_>,
        urls: Vec<String>,
        headers: Option<&Bound<'_, PyAny>>,
        referer: Option<String>,
        timeout: Option<f64>,
    ) -> PyResult<Vec<PyPageResponse>> {
        let o = opts(headers, referer, timeout)?;
        let u: Vec<&str> = urls.iter().map(String::as_str).collect();
        let r = py
            .detach(|| b::block_on(self.0.requests().get_many(&u, &o)))
            .map_err(err)?;
        Ok(r.into_iter().map(PyPageResponse).collect())
    }
    #[pyo3(signature = (urls, parallel=10, request_interval=None, headers=None, referer=None, timeout=Some(15.0)))]
    fn get_many_simultaneous(
        &self,
        py: Python<'_>,
        urls: Vec<String>,
        parallel: usize,
        request_interval: Option<f64>,
        headers: Option<&Bound<'_, PyAny>>,
        referer: Option<String>,
        timeout: Option<f64>,
    ) -> PyResult<(Vec<PyPageResponse>, Vec<String>)> {
        let o = opts(headers, referer, timeout)?;
        let u: Vec<&str> = urls.iter().map(String::as_str).collect();
        let (r, e) = py
            .detach(|| {
                b::block_on(self.0.requests().get_many_simultaneous(
                    &u,
                    parallel,
                    request_interval,
                    &o,
                ))
            })
            .map_err(err)?;
        Ok((r.into_iter().map(PyPageResponse).collect(), e))
    }
}

/// Python: `driver.local_storage`.
#[pyclass(name = "LocalStorage", module = "geocrawler")]
pub struct PyLocalStorage(b::Driver);

methods! { PyLocalStorage, d;
    fn __len__() -> usize = b::block_on(d.local_storage().len());
    fn items() -> Json = b::block_on(d.local_storage().items()).map(|m| Json(Value::Object(m)));
    fn keys() -> Vec<String> = b::block_on(d.local_storage().keys());
    fn get_item(key: String) -> Option<String> = b::block_on(d.local_storage().get_item(&key));
    fn set_item(key: String, value: String) -> () = b::block_on(d.local_storage().set_item(&key, &value));
    fn has_item(key: String) -> bool = b::block_on(d.local_storage().has_item(&key));
    fn remove_item(key: String) -> () = b::block_on(d.local_storage().remove_item(&key));
    fn clear() -> () = b::block_on(d.local_storage().clear());
}

#[pymethods]
impl PyLocalStorage {
    fn __getitem__(&self, py: Python<'_>, key: String) -> PyResult<Option<String>> {
        match py
            .detach(|| b::block_on(self.0.local_storage().get_item(&key)))
            .map_err(err)?
        {
            Some(v) => Ok(Some(v)),
            None => Err(pyo3::exceptions::PyKeyError::new_err(key)),
        }
    }
    fn __setitem__(&self, py: Python<'_>, key: String, value: String) -> PyResult<()> {
        py.detach(|| b::block_on(self.0.local_storage().set_item(&key, &value)))
            .map_err(err)
    }
    fn __contains__(&self, py: Python<'_>, key: String) -> PyResult<bool> {
        py.detach(|| b::block_on(self.0.local_storage().has_item(&key)))
            .map_err(err)
    }
}

// ------------------------------------------------------------------ Driver

/// Python: `Driver`.
#[pyclass(name = "Driver", module = "geocrawler")]
#[derive(Clone)]
pub struct PyDriver(pub b::Driver);

impl PyDriver {
    pub fn wrap(d: b::Driver) -> Self {
        PyDriver(d)
    }
}

methods! { PyDriver, d;
    // ---- navigation
    #[pyo3(signature = (link, bypass_cloudflare=None, js_to_run_before_new_document=None, wait=None, timeout=60.0))]
    fn get(link: String, bypass_cloudflare: Option<CfMode>, js_to_run_before_new_document: Option<String>, wait: Option<f64>, timeout: f64) -> () = d.get_with(&link, GetOptions { bypass_cloudflare: bypass_cloudflare.map(|m| m.0), js_to_run_before_new_document, wait, timeout }).map(|_| ());
    #[pyo3(signature = (link, bypass_cloudflare=None, js_to_run_before_new_document=None, wait=None, timeout=60.0))]
    fn open_link_in_new_tab(link: String, bypass_cloudflare: Option<CfMode>, js_to_run_before_new_document: Option<String>, wait: Option<f64>, timeout: f64) -> () = d.open_link_in_new_tab(&link, GetOptions { bypass_cloudflare: bypass_cloudflare.map(|m| m.0), js_to_run_before_new_document, wait, timeout }).map(|_| ());
    #[pyo3(signature = (link, referer, bypass_cloudflare=None, js_to_run_before_new_document=None, wait=None, timeout=60.0))]
    fn get_via(link: String, referer: String, bypass_cloudflare: Option<CfMode>, js_to_run_before_new_document: Option<String>, wait: Option<f64>, timeout: f64) -> () = d.get_via(&link, &referer, GetOptions { bypass_cloudflare: bypass_cloudflare.map(|m| m.0), js_to_run_before_new_document, wait, timeout }).map(|_| ());
    #[pyo3(signature = (link, bypass_cloudflare=None, js_to_run_before_new_document=None, wait=None, accept_google_cookies=false, timeout=60.0))]
    fn google_get(link: String, bypass_cloudflare: Option<CfMode>, js_to_run_before_new_document: Option<String>, wait: Option<f64>, accept_google_cookies: bool, timeout: f64) -> () = d.google_get(&link, accept_google_cookies, GetOptions { bypass_cloudflare: bypass_cloudflare.map(|m| m.0), js_to_run_before_new_document, wait, timeout }).map(|_| ());
    #[pyo3(signature = (link, bypass_cloudflare=None, js_to_run_before_new_document=None, wait=None, timeout=60.0))]
    fn get_via_this_page(link: String, bypass_cloudflare: Option<CfMode>, js_to_run_before_new_document: Option<String>, wait: Option<f64>, timeout: f64) -> () = d.get_via_this_page(&link, GetOptions { bypass_cloudflare: bypass_cloudflare.map(|m| m.0), js_to_run_before_new_document, wait, timeout }).map(|_| ());
    #[pyo3(signature = (js_to_run_before_new_document=None))]
    fn reload(js_to_run_before_new_document: Option<String>) -> () = d.reload(js_to_run_before_new_document.as_deref()).map(|_| ());
    fn is_in_page(target: String) -> bool = d.is_in_page(&target);
    #[pyo3(signature = (expected_url, wait=Some(8.0), raise_exception=true))]
    fn wait_for_page_to_be(expected_url: StrList, wait: Option<f64>, raise_exception: bool) -> bool = { let u: Vec<&str> = expected_url.0.iter().map(String::as_str).collect(); d.wait_for_page_to_be(&u, wait, raise_exception) };
    // ---- selection
    #[pyo3(signature = (selector, wait=SHORT))]
    fn select(selector: String, wait: Option<f64>) -> Option<PyElement> = d.select(&selector, wait).map(el);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn select_all(selector: String, wait: Option<f64>) -> Vec<PyElement> = d.select_all(&selector, wait).map(els);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn select_iframe(selector: String, wait: Option<f64>) -> Option<PyElement> = d.select_iframe(&selector, wait).map(el);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn count(selector: String, wait: Option<f64>) -> usize = d.count(&selector, wait);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn wait_for_element(selector: String, wait: Option<f64>) -> PyElement = d.wait_for_element(&selector, wait).map(PyElement);
    #[pyo3(signature = (selector, wait=None))]
    fn is_element_present(selector: String, wait: Option<f64>) -> bool = d.is_element_present(&selector, wait);
    #[pyo3(signature = (link_regex=None, wait=SHORT))]
    fn get_iframe_by_link(link_regex: Option<String>, wait: Option<f64>) -> Option<PyElement> = d.get_iframe_by_link(link_regex.as_deref(), wait).map(el);
    #[pyo3(signature = (text, wait=SHORT, r#type=None))]
    fn get_element_containing_text(text: String, wait: Option<f64>, r#type: Option<String>) -> Option<PyElement> = d.get_element_containing_text(&text, wait, r#type.as_deref()).map(el);
    #[pyo3(signature = (text, wait=SHORT, r#type=None))]
    fn get_all_elements_containing_text(text: String, wait: Option<f64>, r#type: Option<String>) -> Vec<PyElement> = d.get_all_elements_containing_text(&text, wait, r#type.as_deref()).map(els);
    #[pyo3(signature = (text, wait=SHORT, r#type=None))]
    fn get_element_with_exact_text(text: String, wait: Option<f64>, r#type: Option<String>) -> Option<PyElement> = d.get_element_with_exact_text(&text, wait, r#type.as_deref()).map(el);
    #[pyo3(signature = (text, wait=SHORT, r#type=None))]
    fn get_all_elements_with_exact_text(text: String, wait: Option<f64>, r#type: Option<String>) -> Vec<PyElement> = d.get_all_elements_with_exact_text(&text, wait, r#type.as_deref()).map(els);
    #[pyo3(signature = (x, y, child_selector=None, wait=SHORT))]
    fn get_element_at_point(x: f64, y: f64, child_selector: Option<String>, wait: Option<f64>) -> Option<PyElement> = d.get_element_at_point(x, y, child_selector.as_deref(), wait).map(el);
    // ---- interaction
    #[pyo3(signature = (selector, wait=SHORT, skip_move=false))]
    fn click(selector: String, wait: Option<f64>, skip_move: bool) -> () = d.click_with(&selector, wait, skip_move);
    #[pyo3(signature = (x, y, skip_move=false))]
    fn click_at_point(x: f64, y: f64, skip_move: bool) -> () = d.click_at_point(x, y, skip_move);
    #[pyo3(signature = (text, wait=SHORT, skip_move=false))]
    fn click_element_containing_text(text: String, wait: Option<f64>, skip_move: bool) -> () = { let _ = skip_move; d.click_element_containing_text(&text, wait) };
    #[pyo3(signature = (selector, text, wait=SHORT))]
    fn r#type(selector: String, text: String, wait: Option<f64>) -> () = d.type_text(&selector, &text, wait);
    #[pyo3(signature = (label, text, wait=SHORT))]
    fn type_by_label(label: String, text: String, wait: Option<f64>) -> () = d.type_by_label(&label, &text, wait);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn clear(selector: String, wait: Option<f64>) -> () = d.clear(&selector, wait);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn focus(selector: String, wait: Option<f64>) -> () = d.focus(&selector, wait);
    #[pyo3(signature = (selector, value, wait=SHORT))]
    fn set_value(selector: String, value: String, wait: Option<f64>) -> () = d.set_value(&selector, &value, wait);
    #[pyo3(signature = (selector, text, wait=SHORT))]
    fn set_text(selector: String, text: String, wait: Option<f64>) -> () = d.set_text(&selector, &text, wait);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn check_element(selector: String, wait: Option<f64>) -> () = d.check_element(&selector, wait);
    #[pyo3(signature = (label, wait=SHORT))]
    fn check_element_by_label(label: String, wait: Option<f64>) -> () = d.check_element_by_label(&label, wait);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn uncheck_element(selector: String, wait: Option<f64>) -> () = d.uncheck_element(&selector, wait);
    #[pyo3(signature = (label, wait=SHORT))]
    fn uncheck_element_by_label(label: String, wait: Option<f64>) -> () = d.uncheck_element_by_label(&label, wait);
    #[pyo3(signature = (label, wait=SHORT))]
    fn get_input_by_label(label: String, wait: Option<f64>) -> PyElement = d.get_input_by_label(&label, wait).map(PyElement);
    #[pyo3(signature = (selector, value=None, index=None, label=None, wait=SHORT))]
    fn select_option(selector: String, value: Option<StrList>, index: Option<IntList>, label: Option<StrList>, wait: Option<f64>) -> () = d.select_option(&selector, &SelectBy { value: value.map(|v| v.0), index: index.map(|v| v.0), label: label.map(|v| v.0) }, wait);
    #[pyo3(signature = (selector, file_path, wait=SHORT))]
    fn upload_file(selector: String, file_path: String, wait: Option<f64>) -> () = d.upload_file(&selector, &file_path, wait);
    #[pyo3(signature = (selector, file_paths, wait=SHORT))]
    fn upload_multiple_files(selector: String, file_paths: Vec<String>, wait: Option<f64>) -> () = { let r: Vec<&str> = file_paths.iter().map(String::as_str).collect(); d.upload_multiple_files(&selector, &r, wait) };
    fn drag_and_drop(from_point: (f64, f64), to_point: (f64, f64)) -> () = d.drag_and_drop(from_point, to_point);
    fn mouse_press(x: f64, y: f64) -> () = d.mouse_press(x, y);
    fn mouse_release(x: f64, y: f64) -> () = d.mouse_release(x, y);
    #[pyo3(signature = (selector, filename, wait_for_download_completion=true, duration=None, wait=SHORT))]
    fn download_element_video(selector: String, filename: String, wait_for_download_completion: bool, duration: Option<f64>, wait: Option<f64>) -> () = d.download_element_video(&selector, &filename, wait_for_download_completion, duration, wait);
    #[pyo3(signature = (selector, filename, wait=SHORT))]
    fn is_element_video_downloaded(selector: String, filename: String, wait: Option<f64>) -> bool = d.is_element_video_downloaded(&selector, &filename, wait);
    fn open_in_devtools() -> () = Ok(d.open_in_devtools());
    #[pyo3(signature = (x, y, is_jump=false))]
    fn move_mouse_to_point(x: f64, y: f64, is_jump: bool) -> () = d.move_mouse_to_point(x, y, is_jump);
    #[pyo3(signature = (selector, wait=SHORT, is_jump=false))]
    fn move_mouse_to_element(selector: String, wait: Option<f64>, is_jump: bool) -> bool = d.move_mouse_to_element(&selector, wait, is_jump);
    #[pyo3(signature = (selector=None, by=1000, smooth_scroll=true, wait=SHORT))]
    fn scroll(selector: Option<String>, by: i64, smooth_scroll: bool, wait: Option<f64>) -> () = d.scroll(selector.as_deref(), by, smooth_scroll, wait);
    #[pyo3(signature = (selector=None, smooth_scroll=true, wait=SHORT))]
    fn scroll_to_bottom(selector: Option<String>, smooth_scroll: bool, wait: Option<f64>) -> () = d.scroll_to_bottom(selector.as_deref(), smooth_scroll, wait);
    #[pyo3(signature = (selector=None, wait=SHORT))]
    fn can_scroll_further(selector: Option<String>, wait: Option<f64>) -> bool = d.can_scroll_further(selector.as_deref(), wait);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn scroll_into_view(selector: String, wait: Option<f64>) -> () = d.scroll_into_view(&selector, wait);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn remove(selector: String, wait: Option<f64>) -> () = d.remove(&selector, wait);
    // ---- extraction
    #[pyo3(signature = (selector, wait=SHORT))]
    fn get_text(selector: String, wait: Option<f64>) -> String = d.get_text(&selector, wait);
    #[pyo3(signature = (selector, attribute, wait=SHORT))]
    fn get_attribute(selector: String, attribute: String, wait: Option<f64>) -> Option<String> = d.get_attribute(&selector, &attribute, wait);
    #[pyo3(signature = (selector, wait=SHORT))]
    fn get_all_attributes(selector: String, wait: Option<f64>) -> Json = d.get_all_attributes(&selector, wait).map(|m| Json(Value::Object(m)));
    #[pyo3(signature = (selector, url_contains_text=None, element_contains_text=None, wait=SHORT))]
    fn get_link(selector: String, url_contains_text: Option<String>, element_contains_text: Option<String>, wait: Option<f64>) -> Option<String> = d.get_link(&selector, url_contains_text.as_deref(), element_contains_text.as_deref(), wait);
    #[pyo3(signature = (selector=None, url_contains_text=None, element_contains_text=None, wait=SHORT))]
    fn get_all_links(selector: Option<String>, url_contains_text: Option<String>, element_contains_text: Option<String>, wait: Option<f64>) -> Vec<String> = d.get_all_links(selector.as_deref(), url_contains_text.as_deref(), element_contains_text.as_deref(), wait);
    #[pyo3(signature = (selector, url_contains_text=None, element_contains_text=None, wait=SHORT))]
    fn get_image_link(selector: String, url_contains_text: Option<String>, element_contains_text: Option<String>, wait: Option<f64>) -> Option<String> = d.get_image_link(&selector, url_contains_text.as_deref(), element_contains_text.as_deref(), wait);
    #[pyo3(signature = (selector=None, url_contains_text=None, element_contains_text=None, wait=SHORT))]
    fn get_all_image_links(selector: Option<String>, url_contains_text: Option<String>, element_contains_text: Option<String>, wait: Option<f64>) -> Vec<String> = d.get_all_image_links(selector.as_deref(), url_contains_text.as_deref(), element_contains_text.as_deref(), wait);
    fn get_js_variable(variable_name: String) -> Json = d.get_js_variable(&variable_name).map(Json);
    // ---- JS / CDP
    #[pyo3(signature = (script, args=None))]
    fn run_js(script: String, args: Option<PyValue>) -> Json = d.run_js(&script, args.as_ref().map(|a| &a.0)).map(Json);
    #[pyo3(signature = (method, params=None))]
    fn run_cdp_command(method: String, params: Option<PyValue>) -> Json = d.run_cdp_command(&method, params.map(|p| p.0).unwrap_or(Value::Object(Map::new()))).map(Json);
    #[pyo3(signature = (script=None))]
    fn run_on_new_document(script: Option<String>) -> () = d.run_on_new_document(script.as_deref());
    fn prevent_fetch_spying() -> () = d.prevent_fetch_spying();
    fn collect_response(request_id: String) -> Json = d.collect_response(&request_id).map(|r| Json(r.to_dict()));
    // ---- cookies / storage
    fn get_cookies() -> Json = d.get_cookies().map(|v| Json(Value::Array(v)));
    fn get_cookies_dict() -> Json = d.get_cookies_dict().map(|m| Json(Value::Object(m)));
    fn add_cookies(cookies: PyValue) -> () = match cookies.0 { Value::Array(a) => d.add_cookies(&a), _ => Err(gc_utils::Error::Value("cookies must be a list of dicts".into())) };
    fn delete_cookies() -> () = d.delete_cookies();
    #[pyo3(name = "get_local_storage")]
    fn get_local_storage_dict() -> Json = d.get_local_storage().map(|m| Json(Value::Object(m)));
    fn add_local_storage(local_storage: PyValue) -> () = match local_storage.0 { Value::Object(m) => d.add_local_storage(&m), _ => Err(gc_utils::Error::Value("local_storage must be a dict".into())) };
    fn delete_local_storage() -> () = d.delete_local_storage();
    fn get_cookies_and_local_storage() -> Json = d.get_cookies_and_local_storage().map(Json);
    fn add_cookies_and_local_storage(site_data: PyValue) -> () = d.add_cookies_and_local_storage(&site_data.0);
    fn delete_cookies_and_local_storage() -> () = d.delete_cookies_and_local_storage();
    // ---- media / files
    #[pyo3(signature = (filename=None))]
    fn save_screenshot(filename: Option<String>) -> String = d.save_screenshot(filename.as_deref());
    #[pyo3(signature = (selector, filename, wait=SHORT))]
    fn save_element_screenshot(selector: String, filename: String, wait: Option<f64>) -> String = d.save_element_screenshot(&selector, &filename, wait);
    #[pyo3(signature = (url, filename=None))]
    fn download_file(url: String, filename: Option<String>) -> String = d.download_file(&url, filename.as_deref());
    // ---- bot handling
    fn get_bot_detected_by() -> Option<String> = d.get_bot_detected_by().map(|o| o.map(|x| x.to_string()));
    fn is_bot_detected() -> bool = d.is_bot_detected();
    fn is_bot_detected_by_cloudflare() -> bool = d.is_bot_detected_by_cloudflare();
    fn detect_and_bypass_cloudflare() -> () = d.detect_and_bypass_cloudflare();
    fn get_turnstile_token() -> Option<String> = d.get_turnstile_token();
    fn prompt_to_solve_captcha() -> Option<String> = Ok(d.prompt_to_solve_captcha());
    #[pyo3(signature = (text=String::from("Press Enter To Continue...")))]
    fn prompt(text: String) -> Option<String> = Ok(d.prompt(&text));
    // ---- misc
    #[pyo3(signature = (n=None))]
    fn sleep(n: Option<f64>) -> () = Ok(d.sleep(n.unwrap_or(0.0)));
    fn short_random_sleep() -> () = Ok(d.short_random_sleep());
    fn long_random_sleep() -> () = Ok(d.long_random_sleep());
    fn sleep_forever() -> () = d.sleep_forever();
    fn block_urls(urls: Vec<String>) -> () = { let r: Vec<&str> = urls.iter().map(String::as_str).collect(); d.block_urls(&r) };
    fn block_images() -> () = d.block_images();
    fn block_images_and_css() -> () = d.block_images_and_css();
    fn grant_all_permissions() -> () = d.grant_all_permissions();
    fn allow_insecure_connections() -> () = d.allow_insecure_connections();
    fn close() -> () = Ok(d.close());
}

#[pymethods]
impl PyDriver {
    /// Python: `Driver(headless=False, proxy=None, profile=None, tiny_profile=False, user_agent=None, window_size=None,
    /// lang=None, beep=False, host=None, port=None, arguments=[], extensions=[], ...)`.
    #[new]
    #[pyo3(signature = (headless=false, proxy=None, profile=None, tiny_profile=false, block_images=false, block_images_and_css=false, wait_for_complete_page_load=true, extensions=None, arguments=None, remove_default_browser_check_argument=false, chrome_executable_path=None, enable_xvfb_virtual_display=false, user_agent=None, window_size=None, lang=None, beep=false, host=None, port=None, human_mode=false, cloudflare=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        headless: bool,
        proxy: Option<String>,
        profile: Option<String>,
        tiny_profile: bool,
        block_images: bool,
        block_images_and_css: bool,
        wait_for_complete_page_load: bool,
        extensions: Option<Vec<String>>,
        arguments: Option<Vec<String>>,
        remove_default_browser_check_argument: bool,
        chrome_executable_path: Option<String>,
        enable_xvfb_virtual_display: bool,
        user_agent: Option<String>,
        window_size: Option<&Bound<'_, PyAny>>,
        lang: Option<String>,
        beep: bool,
        host: Option<String>,
        port: Option<u16>,
        human_mode: bool,
        cloudflare: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let cfg = DriverConfig {
            headless,
            proxy,
            profile,
            tiny_profile,
            block_images,
            block_images_and_css,
            wait_for_complete_page_load,
            extensions: extensions.unwrap_or_default(),
            arguments: arguments.unwrap_or_default(),
            remove_default_browser_check_argument,
            chrome_executable_path,
            enable_xvfb_virtual_display,
            user_agent: user_agent.map(|u| user_agent_of(&u)),
            window_size: window_size.map(window_size_of).transpose()?,
            lang,
            beep,
            host,
            port,
            human_mode,
            cloudflare: cloudflare
                .map(cloudflare_mode)
                .transpose()?
                .unwrap_or(CloudflareMode::Off),
            ..DriverConfig::default()
        };
        py.detach(|| b::Driver::new(cfg)).map(PyDriver).map_err(err)
    }

    // ---- properties (Python exposes these as properties)
    #[getter]
    fn current_url(&self, py: Python<'_>) -> PyResult<String> {
        py.detach(|| self.0.current_url()).map_err(err)
    }
    #[getter]
    fn title(&self, py: Python<'_>) -> PyResult<String> {
        py.detach(|| self.0.title()).map_err(err)
    }
    #[getter]
    fn page_html(&self, py: Python<'_>) -> PyResult<String> {
        py.detach(|| self.0.page_html()).map_err(err)
    }
    #[getter]
    fn page_text(&self, py: Python<'_>) -> PyResult<String> {
        py.detach(|| self.0.page_text()).map_err(err)
    }
    #[getter]
    fn user_agent(&self, py: Python<'_>) -> PyResult<String> {
        py.detach(|| self.0.user_agent()).map_err(err)
    }
    #[getter]
    fn is_human_mode_enabled(&self) -> bool {
        self.0.is_human_mode_enabled()
    }
    fn enable_human_mode(&self) {
        self.0.enable_human_mode()
    }
    fn disable_human_mode(&self) {
        self.0.disable_human_mode()
    }
    /// Python: `driver.requests`.
    #[getter]
    fn requests(&self) -> PyPageRequests {
        PyPageRequests(self.0.clone())
    }
    /// Python: `driver.local_storage`.
    #[getter(local_storage)]
    fn local_storage_accessor(&self) -> PyLocalStorage {
        PyLocalStorage(self.0.clone())
    }
    /// Python: `driver.profile` (a dict; `NoProfileException` without the `profile` option).
    #[getter]
    fn profile<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let p = self.0.profile().map_err(err)?;
        to_py(py, &Value::Object(p.data().clone()))
    }
    #[setter]
    fn set_profile(&self, value: Option<&Bound<'_, PyAny>>) -> PyResult<()> {
        let v = match value {
            None => None,
            Some(o) if o.is_none() => None,
            Some(o) => match to_value(o)? {
                Value::Object(m) => Some(m),
                _ => {
                    return Err(crate::errors::InvalidProfileException::new_err(
                        "Invalid profile format. Profile must be a dictionary or None.",
                    ))
                }
            },
        };
        self.0.set_profile(v).map_err(err)
    }
    /// Python: `driver.before_request_sent(handler)` — `handler(request_id, request, event)`.
    fn before_request_sent(&self, py: Python<'_>, handler: Py<PyAny>) -> PyResult<()> {
        py.detach(|| self.0.before_request_sent(callback(handler)))
            .map_err(err)
    }
    fn after_response_received(&self, py: Python<'_>, handler: Py<PyAny>) -> PyResult<()> {
        py.detach(|| self.0.after_response_received(callback(handler)))
            .map_err(err)
    }
    /// Python: `driver.mouse_press_and_hold(x, y, release_condition=None, release_condition_check_interval=0.5,
    /// click_duration=None)`.
    #[pyo3(signature = (x, y, release_condition=None, release_condition_check_interval=0.5, click_duration=None))]
    fn mouse_press_and_hold(
        &self,
        py: Python<'_>,
        x: f64,
        y: f64,
        release_condition: Option<Py<PyAny>>,
        release_condition_check_interval: f64,
        click_duration: Option<f64>,
    ) -> PyResult<()> {
        let cond: Option<gc_driver::human::ReleaseCondition> = release_condition.map(|f| {
            let f = std::sync::Arc::new(f);
            Box::new(move || {
                let f = f.clone();
                let r = Python::attach(|py| f.call0(py).and_then(|r| r.extract::<bool>(py)));
                Box::pin(async move { r.map_err(|e| gc_utils::Error::Custom(e.to_string())) })
                    as std::pin::Pin<
                        Box<dyn std::future::Future<Output = gc_utils::Result<bool>> + Send>,
                    >
            }) as gc_driver::human::ReleaseCondition
        });
        py.detach(|| {
            self.0.mouse_press_and_hold(
                x,
                y,
                cond,
                release_condition_check_interval,
                click_duration,
            )
        })
        .map_err(err)
    }
    /// Python: `driver.collect_responses(request_ids)`.
    fn collect_responses(&self, py: Python<'_>, request_ids: Vec<String>) -> PyResult<Vec<Json>> {
        py.detach(|| self.0.collect_responses(&request_ids))
            .map(|v| v.into_iter().map(|r| Json(r.to_dict())).collect())
            .map_err(err)
    }
    fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }
    fn __exit__(
        &self,
        py: Python<'_>,
        _t: Option<&Bound<'_, PyAny>>,
        _v: Option<&Bound<'_, PyAny>>,
        _tb: Option<&Bound<'_, PyAny>>,
    ) {
        py.detach(|| self.0.close())
    }
}

/// A Python callable as a `Fn(&str, &Value, &Value)` CDP event handler (runs on a Rust thread, takes the GIL).
fn callback(f: Py<PyAny>) -> impl Fn(&str, &Value, &Value) + Send + Sync + 'static {
    move |id, a, ev| {
        Python::attach(|py| {
            let call = || -> PyResult<()> {
                f.call1(py, (id, to_py(py, a)?, to_py(py, ev)?))?;
                Ok(())
            };
            if let Err(e) = call() {
                e.print(py);
            }
        })
    }
}

pub fn user_agent_of(s: &str) -> UserAgent {
    match s {
        "REAL" => UserAgent::Real,
        "RANDOM" => UserAgent::Random,
        "HASHED" => UserAgent::Hashed,
        other => UserAgent::Custom(other.to_string()),
    }
}

pub fn window_size_of(o: &Bound<'_, PyAny>) -> PyResult<WindowSize> {
    if let Ok(s) = o.extract::<String>() {
        return match s.as_str() {
            "REAL" => Ok(WindowSize::Real),
            "RANDOM" => Ok(WindowSize::Random),
            "HASHED" => Ok(WindowSize::Hashed),
            other => Err(PyValueError::new_err(format!(
                "unknown window size {other:?}"
            ))),
        };
    }
    let (w, h): (u32, u32) = o.extract()?;
    Ok(WindowSize::Fixed(w, h))
}

// ---- argument adapters
pub struct CfMode(pub CloudflareMode);
impl<'a, 'py> FromPyObject<'a, 'py> for CfMode {
    type Error = PyErr;
    fn extract(o: pyo3::Borrowed<'a, 'py, PyAny>) -> Result<Self, Self::Error> {
        cloudflare_mode(&o).map(CfMode)
    }
}
pub struct StrList(pub Vec<String>);
impl<'a, 'py> FromPyObject<'a, 'py> for StrList {
    type Error = PyErr;
    fn extract(o: pyo3::Borrowed<'a, 'py, PyAny>) -> Result<Self, Self::Error> {
        str_or_list(&o).map(StrList)
    }
}
pub struct IntList(pub Vec<usize>);
impl<'a, 'py> FromPyObject<'a, 'py> for IntList {
    type Error = PyErr;
    fn extract(o: pyo3::Borrowed<'a, 'py, PyAny>) -> Result<Self, Self::Error> {
        int_or_list(&o).map(IntList)
    }
}
pub struct PyValue(pub Value);
impl<'a, 'py> FromPyObject<'a, 'py> for PyValue {
    type Error = PyErr;
    fn extract(o: pyo3::Borrowed<'a, 'py, PyAny>) -> Result<Self, Self::Error> {
        to_value(&o).map(PyValue)
    }
}

#[allow(dead_code)]
fn _unused(_: &Bound<'_, PyDict>, _: &Bound<'_, PyList>, _: GetOptions) {
    let _ = get_options;
}
