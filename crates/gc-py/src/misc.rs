//! `bt`, `cl` and `Cache` — free functions with botasaurus's names and defaults.

use crate::convert::{to_py, to_value, Json};
use crate::errors::err;
use gc_core::Cache;
use gc_utils::{bt, cl};
use geocrawler::blocking::block_on;
use pyo3::exceptions::PyKeyError;
use pyo3::prelude::*;
use pyo3::types::PyAny;
use serde_json::Value;

fn val(o: &Bound<'_, PyAny>) -> PyResult<Value> {
    to_value(o)
}

macro_rules! fns {
    ($($(#[$m:meta])* fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty = $body:expr;)*) => {
        $( #[pyfunction] $(#[$m])* fn $name($($arg: $ty),*) -> PyResult<$ret> { $body } )*
    };
}

fns! {
    // ---- bt
    #[pyo3(signature = (data, filename=None, log=true))]
    fn write_json(data: &Bound<'_, PyAny>, filename: Option<String>, log: bool) -> String = bt::write_json(&val(data)?, filename.as_deref().unwrap_or("data"), log).map_err(err);
    fn read_json(filename: String) -> Json = bt::read_json(&filename).map(Json).map_err(err);
    #[pyo3(signature = (data, filename=None, log=true))]
    fn write_csv(data: &Bound<'_, PyAny>, filename: Option<String>, log: bool) -> String = bt::write_csv(&val(data)?, filename.as_deref().unwrap_or("data"), log).map_err(err);
    fn read_csv(filename: String) -> Json = bt::read_csv(&filename).map(Json).map_err(err);
    #[pyo3(signature = (data, filename=None, log=true, convert_strings_to_urls=true))]
    fn write_excel(data: &Bound<'_, PyAny>, filename: Option<String>, log: bool, convert_strings_to_urls: bool) -> String = bt::write_excel(&val(data)?, filename.as_deref().unwrap_or("data"), log, convert_strings_to_urls).map_err(err);
    fn read_excel(filename: String) -> Json = bt::read_excel(&filename).map(Json).map_err(err);
    #[pyo3(signature = (data, filename=None, log=true))]
    fn write_html(data: String, filename: Option<String>, log: bool) -> String = bt::write_html(&data, filename.as_deref().unwrap_or("data"), log).map_err(err);
    fn read_html(filename: String) -> String = bt::read_html(&filename).map_err(err);
    #[pyo3(signature = (data, filename=None, log=true))]
    fn write_file(data: String, filename: Option<String>, log: bool) -> String = bt::write_file(&data, filename.as_deref().unwrap_or("data"), log).map_err(err);
    fn read_file(filename: String) -> String = bt::read_file(&filename).map_err(err);
    #[pyo3(signature = (data, log=true))]
    fn write_temp_json(data: &Bound<'_, PyAny>, log: bool) -> String = bt::write_temp_json(&val(data)?, log).map_err(err);
    fn read_temp_json() -> Json = bt::read_temp_json().map(Json).map_err(err);
    // ---- cl
    #[pyo3(signature = (string, keep_together=Vec::new()))]
    fn snakecase(string: String, keep_together: Vec<String>) -> String = { let k: Vec<&str> = keep_together.iter().map(String::as_str).collect(); Ok(cl::snakecase(&string, &k)) };
    fn camelcase(string: String) -> String = Ok(cl::camelcase(&string));
    fn snakecase_keys(data: &Bound<'_, PyAny>) -> Json = Ok(Json(cl::snakecase_keys(&val(data)?)));
    fn camelcase_keys(data: &Bound<'_, PyAny>) -> Json = Ok(Json(cl::camelcase_keys(&val(data)?)));
    fn extract_numbers(data: &Bound<'_, PyAny>) -> Json = Ok(Json(Value::Array(cl::extract_numbers(&val(data)?))));
    fn extract_number(data: &Bound<'_, PyAny>) -> Json = Ok(Json(cl::extract_number(&val(data)?)));
    fn extract_links(s: String) -> Vec<String> = Ok(cl::extract_links(&s));
    fn extract_emails(s: String) -> Vec<String> = Ok(cl::extract_emails(&s));
    fn extract_otps(s: String) -> Vec<String> = Ok(cl::extract_otps(&s));
    fn extract_path_from_link(link: String) -> String = Ok(cl::extract_path_from_link(&link));
    fn extract_domain_from_link(link: String) -> String = Ok(cl::extract_domain_from_link(&link));
    fn trim_and_collapse_spaces(s: String) -> String = Ok(cl::trim_and_collapse_spaces(&s));
    fn pluralize(word: String, n_items: usize) -> String = Ok(cl::pluralize(&word, n_items));
    fn join_dicts(dicts: Vec<Bound<'_, PyAny>>) -> Json = { let v = dicts.iter().map(|d| val(d)).collect::<PyResult<Vec<_>>>()?; Ok(Json(cl::join_dicts(&v))) };
    fn base64_decode(encoded: String) -> String = cl::base64_decode(&encoded).map_err(err);
    #[pyo3(signature = (link, path=None, query_params=None))]
    fn join_link(link: String, path: Option<String>, query_params: Option<Vec<(String, String)>>) -> String = { let q = query_params.unwrap_or_default(); let r: Vec<(&str, &str)> = q.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect(); Ok(cl::join_link(&link, path.as_deref(), &r)) };
    fn flatten_list(v: &Bound<'_, PyAny>) -> Json = Ok(Json(Value::Array(cl::flatten_list(&val(v)?))));
}

/// A function or a name.
fn fn_name(f: &Bound<'_, PyAny>) -> PyResult<String> {
    if let Ok(s) = f.extract::<String>() {
        return Ok(s);
    }
    f.getattr("__name__")?.extract()
}

/// Python: the static `Cache` class.
#[pyclass(name = "Cache", module = "geocrawler")]
pub struct PyCache;

#[pymethods]
impl PyCache {
    #[classattr]
    const REFRESH: &'static str = "REFRESH";

    #[staticmethod]
    fn set_cache_directory(folder: String) {
        Cache::set_cache_directory(&folder);
    }
    #[staticmethod]
    fn hash(py: Python<'_>, data: &Bound<'_, PyAny>) -> PyResult<String> {
        let _ = py;
        Ok(Cache::hash(&val(data)?))
    }
    #[staticmethod]
    fn put(
        py: Python<'_>,
        func: &Bound<'_, PyAny>,
        key_data: &Bound<'_, PyAny>,
        data: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let (f, k, d) = (fn_name(func)?, val(key_data)?, val(data)?);
        py.detach(|| block_on(Cache::put(&f, &k, &d))).map_err(err)
    }
    #[staticmethod]
    #[pyo3(signature = (func, key_data, raise_exception=true))]
    fn get<'py>(
        py: Python<'py>,
        func: &Bound<'py, PyAny>,
        key_data: &Bound<'py, PyAny>,
        raise_exception: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let (f, k) = (fn_name(func)?, val(key_data)?);
        match py
            .detach(|| block_on(Cache::get_optional(&f, &k)))
            .map_err(err)?
        {
            Some(v) => to_py(py, &v),
            None if raise_exception => Err(PyKeyError::new_err(format!("Cache miss for key: {k}"))),
            None => Ok(py.None().into_bound(py)),
        }
    }
    #[staticmethod]
    fn has(py: Python<'_>, func: &Bound<'_, PyAny>, key_data: &Bound<'_, PyAny>) -> PyResult<bool> {
        let (f, k) = (fn_name(func)?, val(key_data)?);
        py.detach(|| block_on(Cache::has(&f, &k))).map_err(err)
    }
    #[staticmethod]
    fn delete(
        py: Python<'_>,
        func: &Bound<'_, PyAny>,
        key_data: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let (f, k) = (fn_name(func)?, val(key_data)?);
        py.detach(|| block_on(Cache::delete(&f, &k))).map_err(err)
    }
    #[staticmethod]
    #[pyo3(signature = (func=None))]
    fn clear(py: Python<'_>, func: Option<&Bound<'_, PyAny>>) -> PyResult<()> {
        let f = func.map(fn_name).transpose()?;
        py.detach(|| block_on(Cache::clear(f.as_deref())))
            .map_err(err)
    }
}

pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    macro_rules! add { ($($f:ident),*) => { $( m.add_function(wrap_pyfunction!($f, m)?)?; )* }; }
    add!(
        write_json,
        read_json,
        write_csv,
        read_csv,
        write_excel,
        read_excel,
        write_html,
        read_html,
        write_file,
        read_file,
        write_temp_json,
        read_temp_json
    );
    add!(
        snakecase,
        camelcase,
        snakecase_keys,
        camelcase_keys,
        extract_numbers,
        extract_number,
        extract_links,
        extract_emails,
        extract_otps,
        extract_path_from_link,
        extract_domain_from_link,
        trim_and_collapse_spaces,
        pluralize,
        join_dicts,
        base64_decode,
        join_link,
        flatten_list
    );
    m.add_class::<PyCache>()?;
    Ok(())
}
