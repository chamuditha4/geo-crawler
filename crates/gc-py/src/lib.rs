//! `geocrawler._native` — the PyO3 core of the Python package (Phase 8). The user-facing API lives in
//! `python/geocrawler/` and mirrors botasaurus's import paths; this crate holds the fast parts.

mod convert;
mod driver;
mod errors;
mod misc;
mod options;
mod request;
mod runners;

use pyo3::prelude::*;

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    errors::register(m)?;
    m.add_class::<driver::PyDriver>()?;
    m.add_class::<driver::PyElement>()?;
    m.add_class::<driver::PyPageResponse>()?;
    m.add_class::<driver::PyPageRequests>()?;
    m.add_class::<driver::PyLocalStorage>()?;
    m.add_class::<request::PyRequest>()?;
    m.add_class::<request::PyResponse>()?;
    m.add_class::<runners::PyScraper>()?;
    m.add_class::<runners::PyDontCache>()?;
    misc::register(m)?;
    Ok(())
}
