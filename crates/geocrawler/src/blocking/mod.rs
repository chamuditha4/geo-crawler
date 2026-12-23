//! Blocking facade (Phase 7): the same API, synchronous — for simple scripts and the Python bindings (Phase 8).
//!
//! - [`Driver`] and [`Element`] mirror **every** async method of the async types one to one (generated from their
//!   signatures by `tools/gen_blocking.py`); sync methods and builders are reached through `Deref`.
//! - [`Browser`], [`Requests`] and [`Task`] take **sync closures**; they run on `spawn_blocking`, so a slow user function
//!   never blocks the async runtime (CLAUDE.md §10).
//! - [`block_on`] drives any future to completion from synchronous code: on the global runtime from a plain thread, or
//!   from a blocking thread (`spawn_blocking`) / multi-thread runtime worker without deadlocking.
//!
//! ```no_run
//! use geocrawler::blocking::{Browser, Driver};
//! use geocrawler::prelude::*;
//!
//! fn scrape_heading(driver: &Driver, url: String) -> Result<Value> {
//!     driver.get(&url)?;
//!     Ok(json!({ "heading": driver.get_text("h1", Some(4.0))? }))
//! }
//! let scraper = Browser::named("scrape_heading", scrape_heading).configure(|b| b.parallel(4).cache(true));
//! let results = scraper.run(vec!["https://a.com", "https://b.com"]).unwrap();
//! scraper.close();
//! ```

use gc_core::{Error, Result};
use gc_driver::cloudflare::{CloudflareMode, Opponent};
use gc_driver::driver::GetOptions;
use gc_driver::human::{ClickOpts, MoveOpts, ReleaseCondition};
use gc_driver::{DriverConfig, DriverResponse, Rect, SelectBy, Tab};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};
use std::future::Future;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

mod generated;

fn global() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("gc-blocking")
            .build()
            .expect("tokio runtime")
    })
}

/// Run `fut` to completion from synchronous code.
///
/// From a plain thread this uses a process-wide multi-thread runtime. Inside a tokio runtime it uses that runtime
/// (`block_in_place` on a multi-thread worker; directly on a `spawn_blocking` thread). It must **not** be called from a
/// current-thread runtime's own thread — that would deadlock the runtime — use `spawn_blocking` there.
pub fn block_on<F: Future>(fut: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(h) => match h.runtime_flavor() {
            tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| h.block_on(fut))
            }
            _ => h.block_on(fut),
        },
        Err(_) => global().block_on(fut),
    }
}

/// Blocking [`gc_driver::Driver`].
#[derive(Clone)]
pub struct Driver(pub gc_driver::Driver);

impl Deref for Driver {
    type Target = gc_driver::Driver;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Driver {
    /// Python: `Driver(headless=..., ...)`.
    pub fn new(config: DriverConfig) -> Result<Driver> {
        block_on(gc_driver::Driver::new(config)).map(Driver)
    }

    /// Python: `Driver.close()`.
    pub fn close(&self) {
        block_on(self.0.close())
    }

    /// Python: `Driver.before_request_sent(handler)`.
    pub fn before_request_sent<F: Fn(&str, &Value, &Value) + Send + Sync + 'static>(
        &self,
        handler: F,
    ) -> Result<()> {
        block_on(self.0.before_request_sent(handler))
    }

    /// Python: `Driver.after_response_received(handler)`.
    pub fn after_response_received<F: Fn(&str, &Value, &Value) + Send + Sync + 'static>(
        &self,
        handler: F,
    ) -> Result<()> {
        block_on(self.0.after_response_received(handler))
    }
}

/// Blocking [`gc_driver::Element`].
#[derive(Clone)]
pub struct Element(pub gc_driver::Element);

impl Element {
    pub(crate) fn wrap(e: gc_driver::Element) -> Element {
        Element(e)
    }
}

impl Deref for Element {
    type Target = gc_driver::Element;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

fn last_segment(t: &str) -> String {
    t.rsplit("::").next().unwrap_or(t).to_string()
}

async fn on_blocking_thread<R: Send + 'static>(
    f: impl FnOnce() -> Result<R> + Send + 'static,
) -> Result<R> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Custom(format!("scraper thread failed: {e}")))?
}

macro_rules! runner {
    ($name:ident, $inner:ty) => {
        impl Deref for $name {
            type Target = $inner;
            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }
        impl $name {
            /// Apply builder options: `.configure(|b| b.parallel(4).cache(true))`.
            pub fn configure(self, f: impl FnOnce($inner) -> $inner) -> Self {
                $name(f(self.0))
            }
            /// Python: calling the decorated function with `data` (a list runs every item).
            pub fn run(&self, data: impl Serialize) -> Result<Value> {
                block_on(self.0.run(data))
            }
            /// Python: calling the decorated function without arguments (uses the `data` option).
            pub fn run_default_data(&self) -> Result<Value> {
                block_on(self.0.run_default_data())
            }
        }
    };
}

/// Blocking [`gc_core::Browser`] (`@browser`): the scraper is a sync `Fn(&Driver, data) -> Result<R>`.
#[derive(Clone)]
pub struct Browser(pub gc_core::Browser);
runner!(Browser, gc_core::Browser);

impl Browser {
    /// Wrap a sync function; the cache namespace / output file is `name`.
    pub fn named<D, R, F>(name: impl Into<String>, f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: gc_core::IntoTaskOutput + Send + 'static,
        F: Fn(&Driver, D) -> Result<R> + Send + Sync + 'static,
    {
        let f = Arc::new(f);
        Browser(gc_core::Browser::owned(name, move |driver, data: D| {
            let f = f.clone();
            on_blocking_thread(move || f(&Driver(driver), data))
        }))
    }

    /// Python: a scraper taking `(driver, data, metadata)`.
    pub fn named_with_metadata<D, M, R, F>(name: impl Into<String>, f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        M: DeserializeOwned + Send + 'static,
        R: gc_core::IntoTaskOutput + Send + 'static,
        F: Fn(&Driver, D, M) -> Result<R> + Send + Sync + 'static,
    {
        let f = Arc::new(f);
        let name = name.into();
        let inner = gc_core::Browser::scraper_with_metadata(
            move |driver: &gc_driver::Driver, data: D, meta: M| {
                let (f, driver) = (f.clone(), driver.clone());
                async move { on_blocking_thread(move || f(&Driver(driver), data, meta)).await }
            },
        );
        Browser(inner.name(name))
    }

    /// [`Browser::named`] using the function's own name (fn items only; closures need `named`).
    pub fn scraper<D, R, F>(f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: gc_core::IntoTaskOutput + Send + 'static,
        F: Fn(&Driver, D) -> Result<R> + Send + Sync + 'static,
    {
        Self::named(last_segment(std::any::type_name::<F>()), f)
    }

    /// Python: `scraper.close()` — closes pooled drivers.
    pub fn close(&self) {
        block_on(self.0.close())
    }
}

/// Blocking [`gc_core::Requests`] (`@request`): `Fn(Request, data) -> Result<R>`; use [`block_on`] with the request's
/// async calls inside.
#[derive(Clone)]
pub struct Requests(pub gc_core::Requests);
runner!(Requests, gc_core::Requests);

impl Requests {
    pub fn named<D, R, F>(name: impl Into<String>, f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: gc_core::IntoTaskOutput + Send + 'static,
        F: Fn(gc_request::Request, D) -> Result<R> + Send + Sync + 'static,
    {
        let f = Arc::new(f);
        Requests(gc_core::Requests::named(name, move |req, data: D| {
            let f = f.clone();
            on_blocking_thread(move || f(req, data))
        }))
    }

    /// Python: a scraper taking `(request, data, metadata)`.
    pub fn named_with_metadata<D, M, R, F>(name: impl Into<String>, f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        M: DeserializeOwned + Send + 'static,
        R: gc_core::IntoTaskOutput + Send + 'static,
        F: Fn(gc_request::Request, D, M) -> Result<R> + Send + Sync + 'static,
    {
        let f = Arc::new(f);
        let inner = gc_core::Requests::scraper_with_metadata(
            move |req: gc_request::Request, data: D, meta: M| {
                let f = f.clone();
                async move { on_blocking_thread(move || f(req, data, meta)).await }
            },
        );
        Requests(inner.name(name))
    }

    pub fn scraper<D, R, F>(f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: gc_core::IntoTaskOutput + Send + 'static,
        F: Fn(gc_request::Request, D) -> Result<R> + Send + Sync + 'static,
    {
        Self::named(last_segment(std::any::type_name::<F>()), f)
    }

    pub fn close(&self) {
        self.0.close()
    }
}

/// Blocking [`gc_core::Task`] (`@task`): `Fn(data) -> Result<R>`.
#[derive(Clone)]
pub struct Task(pub gc_core::Task);
runner!(Task, gc_core::Task);

impl Task {
    pub fn named<D, R, F>(name: impl Into<String>, f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: gc_core::IntoTaskOutput + Send + 'static,
        F: Fn(D) -> Result<R> + Send + Sync + 'static,
    {
        let f = Arc::new(f);
        Task(gc_core::Task::named(name, move |data: D| {
            let f = f.clone();
            on_blocking_thread(move || f(data))
        }))
    }

    /// Python: a scraper taking `(data, metadata)`.
    pub fn named_with_metadata<D, M, R, F>(name: impl Into<String>, f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        M: DeserializeOwned + Send + 'static,
        R: gc_core::IntoTaskOutput + Send + 'static,
        F: Fn(D, M) -> Result<R> + Send + Sync + 'static,
    {
        let f = Arc::new(f);
        let inner = gc_core::Task::scraper_with_metadata(move |data: D, meta: M| {
            let f = f.clone();
            async move { on_blocking_thread(move || f(data, meta)).await }
        });
        Task(inner.name(name))
    }

    pub fn scraper<D, R, F>(f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: gc_core::IntoTaskOutput + Send + 'static,
        F: Fn(D) -> Result<R> + Send + Sync + 'static,
    {
        Self::named(last_segment(std::any::type_name::<F>()), f)
    }

    pub fn close(&self) {
        self.0.close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn task_runs_sync_closures_without_a_user_runtime() {
        let t = Task::named("blocking_double", |n: i64| Ok(json!(n * 2)))
            .configure(|t| t.no_output().parallel(2));
        assert_eq!(t.run(json!([1, 2, 3])).unwrap(), json!([2, 4, 6]));
        assert_eq!(t.run(json!(5)).unwrap(), json!(10));
    }

    #[test]
    fn slow_sync_functions_do_not_block_other_items() {
        let t = Task::named("blocking_sleepy", |ms: u64| {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            Ok(json!(ms))
        })
        .configure(|t| t.no_output().parallel(4));
        let start = std::time::Instant::now();
        assert_eq!(
            t.run(json!([300, 300, 300, 300])).unwrap(),
            json!([300, 300, 300, 300])
        );
        assert!(
            start.elapsed() < std::time::Duration::from_millis(900),
            "ran in parallel: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn block_on_works_from_a_runtime_worker_and_a_blocking_thread() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            assert_eq!(block_on(async { 7 }), 7); // runtime worker thread
            let v = tokio::task::spawn_blocking(|| block_on(async { 8 }))
                .await
                .unwrap();
            assert_eq!(v, 8); // blocking thread
        });
        assert_eq!(block_on(async { 9 }), 9); // plain thread, global runtime
    }

    #[test]
    fn errors_from_sync_closures_are_the_tasks_errors() {
        let t = Task::named("blocking_fail", |_: i64| -> Result<Value> {
            Err(Error::Custom("nope".into()))
        })
        .configure(|t| t.no_output().raise_exception(true));
        assert!(t.run(json!(1)).is_err());
    }
}
