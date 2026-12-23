//! Python: `@request` (`request_decorator.py`).
//!
//! Same runner semantics as `@task` (cache, retry, parallel, DontCache, output, error logs) — implemented
//! by building a [`Task`] per call whose handler creates a fresh [`Request`] for every attempt, with the
//! proxy (single / cycled list / fn / Proxy Timeline lease) and user agent evaluated per item.

use crate::browser::ProxySource;
use crate::cache::Cache;
use crate::dyn_opt::Dyn;
use crate::runner::{AsyncQueue, AsyncResult};
use crate::task::{BoxFut, Handler, IntoTaskOutput, Task, TaskOptions};
use gc_request::Request;
use gc_utils::{Error, ErrorKind, Format, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::future::Future;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::time::Duration;

use crate::cache::{CacheMode, CacheStorage};
use crate::output::OutputSpec;

/// Every `@request` option: the `@task` options plus `proxy` and `user_agent`.
#[derive(Clone, Default)]
pub struct RequestsOptions {
    pub task: TaskOptions,
    pub proxy: ProxySource,
    pub user_agent: Option<Dyn<String>>,
    /// Errors that mean "this proxy is burned" (besides HTTP 403/429 seen by the client).
    pub ban_errors: Vec<ErrorKind>,
}

struct Inner {
    name: String,
    // (Request, data, metadata) -> output
    f: Arc<dyn Fn(Request, Value, Value) -> BoxFut + Send + Sync>,
    opts: RequestsOptions,
}

/// A `@request`-style scraper. The function receives a ready [`Request`] (by value — it is a cheap handle):
///
/// ```no_run
/// # use gc_core::Requests;
/// # use gc_request::Request;
/// # use serde_json::{json, Value};
/// async fn scrape(req: Request, url: String) -> gc_utils::Result<Value> {
///     let page = req.get(&url).send().await?;
///     Ok(json!({ "url": url, "title": page.soup().select_one("title")?.map(|t| t.text()) }))
/// }
/// # async fn demo() -> gc_utils::Result<()> {
/// let scraper = Requests::scraper(scrape).parallel(20).max_retry(3);
/// let results = scraper.run(vec!["https://example.com/"]).await?;
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct Requests {
    inner: Arc<Inner>,
}

fn last_segment(t: &str) -> String {
    t.rsplit("::").next().unwrap_or(t).to_string()
}

impl Requests {
    /// The options this scraper was configured with.
    pub fn options(&self) -> &RequestsOptions {
        &self.inner.opts
    }

    /// Wrap `async fn(Request, D) -> Result<R>`; the name (cache folder / output file) is the function's name.
    pub fn scraper<D, R, F, Fut>(f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: IntoTaskOutput,
        F: Fn(Request, D) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
    {
        let name = last_segment(std::any::type_name::<F>());
        Self::named(name, f)
    }

    /// [`Requests::scraper`] with an explicit name (needed for closures).
    pub fn named<D, R, F, Fut>(name: impl Into<String>, f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: IntoTaskOutput,
        F: Fn(Request, D) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
    {
        Self::build(
            name.into(),
            move |req, data, _meta| match serde_json::from_value::<D>(data) {
                Ok(d) => {
                    let fut = f(req, d);
                    Box::pin(async move { fut.await.map(IntoTaskOutput::into_task_output) })
                }
                Err(e) => Box::pin(async move { Err(Error::Json(e)) }),
            },
        )
    }

    /// Python: scraper taking `(request, data, metadata)`.
    pub fn scraper_with_metadata<D, M, R, F, Fut>(f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        M: DeserializeOwned + Send + 'static,
        R: IntoTaskOutput,
        F: Fn(Request, D, M) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
    {
        let name = last_segment(std::any::type_name::<F>());
        Self::build(name, move |req, data, meta| {
            match (
                serde_json::from_value::<D>(data),
                serde_json::from_value::<M>(meta),
            ) {
                (Ok(d), Ok(m)) => {
                    let fut = f(req, d, m);
                    Box::pin(async move { fut.await.map(IntoTaskOutput::into_task_output) })
                }
                (Err(e), _) | (_, Err(e)) => Box::pin(async move { Err(Error::Json(e)) }),
            }
        })
    }

    fn build(
        name: String,
        f: impl Fn(Request, Value, Value) -> BoxFut + Send + Sync + 'static,
    ) -> Self {
        Requests {
            inner: Arc::new(Inner {
                name,
                f: Arc::new(f),
                opts: RequestsOptions::default(),
            }),
        }
    }

    /// Override the cache / output name.
    pub fn name(self, name: impl Into<String>) -> Self {
        let i = &*self.inner;
        Requests {
            inner: Arc::new(Inner {
                name: name.into(),
                f: i.f.clone(),
                opts: i.opts.clone(),
            }),
        }
    }

    /// Replace all options.
    pub fn with_options(self, opts: RequestsOptions) -> Self {
        let i = &*self.inner;
        Requests {
            inner: Arc::new(Inner {
                name: i.name.clone(),
                f: i.f.clone(),
                opts,
            }),
        }
    }

    /// Change options: `scraper.configure(|o| o.parallel(10))`.
    pub fn configure(self, f: impl FnOnce(RequestsOptions) -> RequestsOptions) -> Self {
        let o = f(self.inner.opts.clone());
        self.with_options(o)
    }

    pub fn fn_name(&self) -> &str {
        &self.inner.name
    }

    /// Stub for symmetry with `@browser` (Python: `close()` does nothing for `@request`).
    pub fn close(&self) {}

    /// Build the [`Task`] for one call: a handler that makes a fresh `Request` per attempt.
    fn task(&self, o: &RequestsOptions) -> Task {
        let cycle = Arc::new(AtomicUsize::new(0));
        let (f, name, opts) = (self.inner.f.clone(), self.inner.name.clone(), o.clone());
        let handler: Handler = Arc::new(move |data: Value, meta: Value| -> BoxFut {
            let (f, name, opts, cycle) = (f.clone(), name.clone(), opts.clone(), cycle.clone());
            Box::pin(async move {
                // a new identity per attempt: proxy (cycled / fn / timeline lease) and user agent for THIS item
                let session = match &opts.proxy {
                    ProxySource::Timeline(tl) => Some(tl.session(&name, &Cache::hash(&data))?),
                    _ => None,
                };
                let proxy = if session.is_none() {
                    opts.proxy.next(&data, &cycle)
                } else {
                    None
                };
                let ua = opts.user_agent.as_ref().map(|u| u.resolve(&data));
                let mut req = Request::with(proxy, ua);
                if let Some(s) = &session {
                    req = req.session(s.clone());
                }
                let out = f(req, data, meta).await;
                if let Some(s) = &session {
                    match &out {
                        Ok(_) => s.success(),
                        Err(e)
                            if e.kind() == ErrorKind::CloudflareDetection
                                || opts.ban_errors.contains(&e.kind()) =>
                        {
                            s.banned_because(e)
                        }
                        Err(e) => s.failure(e),
                    }
                }
                out
            })
        });
        Task::from_handler(name_of(&self.inner), handler).with_options(o.task.clone())
    }

    /// Python: `wrapper(data)`.
    pub async fn run(&self, data: impl Serialize) -> Result<Value> {
        self.run_with(data, self.inner.opts.clone()).await
    }

    /// Python: `wrapper()` using the `data` option.
    pub async fn run_default_data(&self) -> Result<Value> {
        let o = &self.inner.opts;
        let d = o
            .task
            .data
            .as_ref()
            .map(|d| d.resolve(&Value::Null))
            .unwrap_or(Value::Null);
        self.run(d).await
    }

    /// Python: `wrapper(data, **kwargs)` — run with call-level option overrides.
    pub async fn run_with(&self, data: impl Serialize, opts: RequestsOptions) -> Result<Value> {
        self.task(&opts).run_with(data, opts.task.clone()).await
    }

    /// Python: `run_async=True`.
    pub fn run_async(&self, data: impl Serialize) -> Result<AsyncResult> {
        self.task(&self.inner.opts).run_async(data)
    }

    /// Python: `async_queue=True`.
    pub fn async_queue(&self) -> AsyncQueue {
        self.task(&self.inner.opts).async_queue()
    }
}

fn name_of(i: &Inner) -> String {
    i.name.clone()
}

macro_rules! forward_task {
    ($($(#[$m:meta])* $name:ident ( $ty:ty );)*) => {
        impl RequestsOptions {
            $( $(#[$m])* pub fn $name(mut self, v: $ty) -> Self { self.task = self.task.$name(v); self } )*
        }
        impl Requests {
            $( $(#[$m])* pub fn $name(self, v: $ty) -> Self { self.configure(|o| o.$name(v)) } )*
        }
    };
}
forward_task! {
    /// Python: `parallel=<int>`
    parallel(usize);
    /// Python: `data=<value>`
    data(Value);
    /// Python: `metadata`
    metadata(Value);
    /// Python: `expires_in`
    expires_in(Duration);
    /// Python: `cache_storage`
    cache_storage(Arc<dyn CacheStorage>);
    /// Python: `beep`
    beep(bool);
    /// Python: `close_on_crash`
    close_on_crash(bool);
    /// Python: `output`
    output(OutputSpec);
    /// Python: `raise_exception`
    raise_exception(bool);
    /// Python: `max_retry`
    max_retry(usize);
    /// Python: `retry_wait`
    retry_wait(Duration);
    /// Python: `create_error_logs`
    create_error_logs(bool);
    /// Per-item timeout (extension)
    timeout(Duration);
}

impl RequestsOptions {
    pub fn cache(mut self, m: impl Into<CacheMode>) -> Self {
        self.task = self.task.cache(m);
        self
    }
    pub fn parallel_fn(mut self, f: impl Fn(&Value) -> usize + Send + Sync + 'static) -> Self {
        self.task = self.task.parallel_fn(f);
        self
    }
    pub fn data_fn(mut self, f: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Self {
        self.task = self.task.data_fn(f);
        self
    }
    pub fn no_output(mut self) -> Self {
        self.task = self.task.no_output();
        self
    }
    pub fn output_name(mut self, n: impl Into<String>) -> Self {
        self.task = self.task.output_name(n);
        self
    }
    pub fn output_fn(mut self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Self {
        self.task = self.task.output_fn(f);
        self
    }
    pub fn output_formats(mut self, f: impl IntoIterator<Item = Format>) -> Self {
        self.task = self.task.output_formats(f);
        self
    }
    pub fn must_raise_exceptions(mut self, k: impl IntoIterator<Item = ErrorKind>) -> Self {
        self.task = self.task.must_raise_exceptions(k);
        self
    }
    /// Python: `proxy=` (single, list, fn or Proxy Timeline).
    pub fn proxy(mut self, p: ProxySource) -> Self {
        self.proxy = p;
        self
    }
    /// Python: `user_agent=<str>`
    pub fn user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = Some(Dyn::Value(ua.into()));
        self
    }
    /// Python: `user_agent=fn(data)`
    pub fn user_agent_fn(mut self, f: impl Fn(&Value) -> String + Send + Sync + 'static) -> Self {
        self.user_agent = Some(Dyn::from_fn(f));
        self
    }
    /// Error kinds that ban the leased proxy.
    pub fn ban_errors(mut self, k: impl IntoIterator<Item = ErrorKind>) -> Self {
        self.ban_errors = k.into_iter().collect();
        self
    }
    /// Python: `use_stealth` is deprecated; accepted, prints Python's exact warning.
    pub fn use_stealth(self, on: bool) -> Self {
        if on {
            println!("The use_stealth option has been deprecated and will be removed in future releases. Botasaurus now includes best stealth protection enabled by default. To avoid this warning, please remove use_stealth=True from your code.");
        }
        self
    }
}

impl Requests {
    pub fn cache(self, m: impl Into<CacheMode>) -> Self {
        self.configure(|o| o.cache(m))
    }
    pub fn parallel_fn(self, f: impl Fn(&Value) -> usize + Send + Sync + 'static) -> Self {
        self.configure(|o| o.parallel_fn(f))
    }
    pub fn no_output(self) -> Self {
        self.configure(RequestsOptions::no_output)
    }
    pub fn output_name(self, n: impl Into<String>) -> Self {
        self.configure(|o| o.output_name(n))
    }
    pub fn output_fn(self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Self {
        self.configure(|o| o.output_fn(f))
    }
    pub fn output_formats(self, f: impl IntoIterator<Item = Format>) -> Self {
        self.configure(|o| o.output_formats(f))
    }
    pub fn must_raise_exceptions(self, k: impl IntoIterator<Item = ErrorKind>) -> Self {
        self.configure(|o| o.must_raise_exceptions(k))
    }
    pub fn proxy(self, p: ProxySource) -> Self {
        self.configure(|o| o.proxy(p))
    }
    pub fn user_agent(self, ua: impl Into<String>) -> Self {
        self.configure(|o| o.user_agent(ua))
    }
    pub fn user_agent_fn(self, f: impl Fn(&Value) -> String + Send + Sync + 'static) -> Self {
        self.configure(|o| o.user_agent_fn(f))
    }
    pub fn ban_errors(self, k: impl IntoIterator<Item = ErrorKind>) -> Self {
        self.configure(|o| o.ban_errors(k))
    }
    pub fn use_stealth(self, on: bool) -> Self {
        self.configure(|o| o.use_stealth(on))
    }
}
