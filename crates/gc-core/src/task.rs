//! Python: `@task` (`task_decorator.py`). One options struct plus a runner.
//!
//! Python decorators accept per-call `**kwargs` overrides; here that is
//! [`Task::run_with`] taking a full [`TaskOptions`].

use crate::cache::{CacheMode, CacheStorage, DontCache, FileCacheStorage};
use crate::dyn_opt::Dyn;
use crate::error_logs::save_error_logs;
use crate::output::{write_output, OutputSpec};
use crate::par::bounded_map;
use gc_utils::env::is_production;
use gc_utils::prompt::beep_input;
use gc_utils::{py_json_dumps, Error, ErrorKind, Format, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// What a scraper function produced.
#[derive(Debug, Clone)]
pub struct TaskOutput {
    pub value: Value,
    /// `true` for [`DontCache`]: delete the cache entry, return the inner value.
    pub dont_cache: bool,
}

/// Conversion of a scraper's return value into [`TaskOutput`].
pub trait IntoTaskOutput {
    fn into_task_output(self) -> TaskOutput;
}
impl IntoTaskOutput for Value {
    fn into_task_output(self) -> TaskOutput {
        TaskOutput {
            value: self,
            dont_cache: false,
        }
    }
}
impl IntoTaskOutput for DontCache<Value> {
    fn into_task_output(self) -> TaskOutput {
        TaskOutput {
            value: self.0,
            dont_cache: true,
        }
    }
}
impl IntoTaskOutput for TaskOutput {
    fn into_task_output(self) -> TaskOutput {
        self
    }
}
impl From<Value> for TaskOutput {
    fn from(value: Value) -> Self {
        value.into_task_output()
    }
}
impl From<DontCache<Value>> for TaskOutput {
    fn from(v: DontCache<Value>) -> Self {
        v.into_task_output()
    }
}
impl IntoTaskOutput for () {
    fn into_task_output(self) -> TaskOutput {
        Value::Null.into_task_output()
    }
}

type BoxFut = Pin<Box<dyn Future<Output = Result<TaskOutput>> + Send>>;
type Handler = Arc<dyn Fn(Value, Value) -> BoxFut + Send + Sync>;

/// Every `@task` option (Python names). All overridable per call.
#[derive(Clone)]
pub struct TaskOptions {
    pub parallel: Option<Dyn<usize>>,
    pub data: Option<Dyn<Value>>,
    pub metadata: Option<Value>,
    pub cache: CacheMode,
    pub expires_in: Option<Duration>,
    pub cache_storage: Option<Arc<dyn CacheStorage>>,
    pub beep: bool,
    pub close_on_crash: bool,
    pub output: OutputSpec,
    pub output_formats: Option<Vec<Format>>,
    pub raise_exception: bool,
    pub must_raise_exceptions: Vec<ErrorKind>,
    pub max_retry: Option<usize>,
    pub retry_wait: Option<Duration>,
    pub create_error_logs: bool,
    /// Per-item timeout (geo-crawler extension; `None` = Python behaviour).
    pub timeout: Option<Duration>,
}

impl Default for TaskOptions {
    fn default() -> Self {
        Self {
            parallel: None,
            data: None,
            metadata: None,
            cache: CacheMode::Off,
            expires_in: None,
            cache_storage: None,
            beep: false,
            close_on_crash: false,
            output: OutputSpec::Default,
            output_formats: None,
            raise_exception: false,
            must_raise_exceptions: vec![],
            max_retry: None,
            retry_wait: None,
            create_error_logs: true,
            timeout: None,
        }
    }
}

macro_rules! setters {
    ($($(#[$m:meta])* $name:ident : $ty:ty => $field:ident = $conv:expr;)*) => {
        $( $(#[$m])* pub fn $name(mut self, v: $ty) -> Self { self.$field = $conv(v); self } )*
    };
}

impl TaskOptions {
    setters! {
        /// Python: `parallel=<int>`
        parallel: usize => parallel = |v| Some(Dyn::Value(v));
        /// Python: `data=<value>`
        data: Value => data = |v| Some(Dyn::Value(v));
        /// Python: `metadata`
        metadata: Value => metadata = Some;
        /// Python: `cache=True|False|"REFRESH"`
        cache: CacheMode => cache = |v| v;
        /// Python: `expires_in`
        expires_in: Duration => expires_in = Some;
        /// Python: `cache_storage`
        cache_storage: Arc<dyn CacheStorage> => cache_storage = Some;
        /// Python: `beep`
        beep: bool => beep = |v| v;
        /// Python: `close_on_crash`
        close_on_crash: bool => close_on_crash = |v| v;
        /// Python: `output`
        output: OutputSpec => output = |v| v;
        /// Python: `raise_exception`
        raise_exception: bool => raise_exception = |v| v;
        /// Python: `max_retry`
        max_retry: usize => max_retry = Some;
        /// Python: `retry_wait` (seconds)
        retry_wait: Duration => retry_wait = Some;
        /// Python: `create_error_logs`
        create_error_logs: bool => create_error_logs = |v| v;
        /// Per-item timeout (extension).
        timeout: Duration => timeout = Some;
    }

    /// Python: `parallel=<fn>` — prints `Running {n} Requests in Parallel`.
    pub fn parallel_fn(mut self, f: impl Fn(&Value) -> usize + Send + Sync + 'static) -> Self {
        self.parallel = Some(Dyn::from_fn(f));
        self
    }
    /// Python: `data=<fn>`
    pub fn data_fn(mut self, f: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Self {
        self.data = Some(Dyn::from_fn(f));
        self
    }
    /// Python: `output=None`
    pub fn no_output(mut self) -> Self {
        self.output = OutputSpec::None;
        self
    }
    /// Python: `output="filename"`
    pub fn output_name(mut self, name: impl Into<String>) -> Self {
        self.output = OutputSpec::Name(name.into());
        self
    }
    /// Python: `output=fn(data, result)`
    pub fn output_fn(mut self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Self {
        self.output = OutputSpec::Func(Arc::new(f));
        self
    }
    /// Python: `output_formats=[...]`
    pub fn output_formats(mut self, f: impl IntoIterator<Item = Format>) -> Self {
        self.output_formats = Some(f.into_iter().collect());
        self
    }
    /// Python: `must_raise_exceptions=[...]` (matched by [`ErrorKind`]).
    pub fn must_raise_exceptions(mut self, k: impl IntoIterator<Item = ErrorKind>) -> Self {
        self.must_raise_exceptions = k.into_iter().collect();
        self
    }
}

static PRINTED_RUNNING: AtomicBool = AtomicBool::new(false);

/// Python: `print_running()` — "Running" once per process.
pub fn print_running() {
    if !PRINTED_RUNNING.swap(true, Ordering::SeqCst) {
        println!("Running");
    }
}

fn last_segment(type_name: &str) -> String {
    type_name
        .rsplit("::")
        .next()
        .unwrap_or(type_name)
        .to_string()
}

fn display_input(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_json_dumps(other),
    }
}

struct Inner {
    name: String,
    handler: Handler,
    opts: TaskOptions,
}

/// A `@task`-style scraper: a function plus its options.
///
/// ```no_run
/// # use gc_core::Task;
/// # use serde_json::{json, Value};
/// # async fn scrape(s: String) -> gc_utils::Result<Value> { Ok(json!(s)) }
/// # async fn demo() -> gc_utils::Result<()> {
/// let t = Task::scraper(scrape).cache(true).max_retry(3);
/// let results = t.run(json!(["a", "b"])).await?;
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct Task {
    inner: Arc<Inner>,
}

impl Task {
    /// Wrap `f(data) -> Result<output>`. The cache namespace / output filename is the function's
    /// name (Python `func.__name__`); override it with [`Task::named`].
    pub fn scraper<D, R, F, Fut>(f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: IntoTaskOutput,
        F: Fn(D) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
    {
        let name = last_segment(std::any::type_name::<F>());
        Self::named(name, f)
    }

    /// Like [`Task::scraper`] with an explicit name (use this for closures).
    pub fn named<D, R, F, Fut>(name: impl Into<String>, f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: IntoTaskOutput,
        F: Fn(D) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
    {
        let handler: Handler =
            Arc::new(move |data, _meta| match serde_json::from_value::<D>(data) {
                Ok(d) => {
                    let fut = f(d);
                    Box::pin(async move { fut.await.map(IntoTaskOutput::into_task_output) })
                }
                Err(e) => Box::pin(async move { Err(Error::Json(e)) }),
            });
        Self::from_handler(name.into(), handler)
    }

    /// Python: scraper taking `(data, metadata)`.
    pub fn scraper_with_metadata<D, M, R, F, Fut>(f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        M: DeserializeOwned + Send + 'static,
        R: IntoTaskOutput,
        F: Fn(D, M) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
    {
        let name = last_segment(std::any::type_name::<F>());
        let handler: Handler = Arc::new(move |data, meta| {
            match (
                serde_json::from_value::<D>(data),
                serde_json::from_value::<M>(meta),
            ) {
                (Ok(d), Ok(m)) => {
                    let fut = f(d, m);
                    Box::pin(async move { fut.await.map(IntoTaskOutput::into_task_output) })
                }
                (Err(e), _) | (_, Err(e)) => Box::pin(async move { Err(Error::Json(e)) }),
            }
        });
        Self::from_handler(name, handler)
    }

    fn from_handler(name: String, handler: Handler) -> Self {
        Self {
            inner: Arc::new(Inner {
                name,
                handler,
                opts: TaskOptions::default(),
            }),
        }
    }

    /// Override the function name used for cache folder / output filename.
    pub fn name(self, name: impl Into<String>) -> Self {
        let i = &*self.inner;
        Self {
            inner: Arc::new(Inner {
                name: name.into(),
                handler: i.handler.clone(),
                opts: i.opts.clone(),
            }),
        }
    }

    /// Replace all options.
    pub fn with_options(self, opts: TaskOptions) -> Self {
        let i = &*self.inner;
        Self {
            inner: Arc::new(Inner {
                name: i.name.clone(),
                handler: i.handler.clone(),
                opts,
            }),
        }
    }

    fn map_opts(self, f: impl FnOnce(TaskOptions) -> TaskOptions) -> Self {
        let o = f(self.inner.opts.clone());
        self.with_options(o)
    }

    /// The function name (cache namespace).
    pub fn fn_name(&self) -> &str {
        &self.inner.name
    }

    /// Python: stub `close()` so accidentally swapping decorators doesn't fail.
    pub fn close(&self) {}

    /// Python: `parallel=<int>`
    pub fn parallel(self, n: usize) -> Self {
        self.map_opts(|o| o.parallel(n))
    }
    /// Python: `parallel=<fn>`
    pub fn parallel_fn(self, f: impl Fn(&Value) -> usize + Send + Sync + 'static) -> Self {
        self.map_opts(|o| o.parallel_fn(f))
    }
    /// Python: `data=<value>`
    pub fn data(self, v: Value) -> Self {
        self.map_opts(|o| o.data(v))
    }
    /// Python: `data=<fn>`
    pub fn data_fn(self, f: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Self {
        self.map_opts(|o| o.data_fn(f))
    }
    /// Python: `metadata`
    pub fn metadata(self, v: Value) -> Self {
        self.map_opts(|o| o.metadata(v))
    }
    /// Python: `cache=True|False|"REFRESH"` (accepts `bool` or [`CacheMode`]).
    pub fn cache(self, m: impl Into<CacheMode>) -> Self {
        self.map_opts(|o| o.cache(m.into()))
    }
    /// Python: `expires_in`
    pub fn expires_in(self, d: Duration) -> Self {
        self.map_opts(|o| o.expires_in(d))
    }
    /// Python: `cache_storage`
    pub fn cache_storage(self, s: Arc<dyn CacheStorage>) -> Self {
        self.map_opts(|o| o.cache_storage(s))
    }
    /// Python: `beep`
    pub fn beep(self, b: bool) -> Self {
        self.map_opts(|o| o.beep(b))
    }
    /// Python: `close_on_crash`
    pub fn close_on_crash(self, b: bool) -> Self {
        self.map_opts(|o| o.close_on_crash(b))
    }
    /// Python: `output=...`
    pub fn output(self, s: OutputSpec) -> Self {
        self.map_opts(|o| o.output(s))
    }
    /// Python: `output=None`
    pub fn no_output(self) -> Self {
        self.map_opts(TaskOptions::no_output)
    }
    /// Python: `output="filename"`
    pub fn output_name(self, n: impl Into<String>) -> Self {
        self.map_opts(|o| o.output_name(n))
    }
    /// Python: `output=fn(data, result)`
    pub fn output_fn(self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Self {
        self.map_opts(|o| o.output_fn(f))
    }
    /// Python: `output_formats`
    pub fn output_formats(self, f: impl IntoIterator<Item = Format>) -> Self {
        self.map_opts(|o| o.output_formats(f))
    }
    /// Python: `raise_exception`
    pub fn raise_exception(self, b: bool) -> Self {
        self.map_opts(|o| o.raise_exception(b))
    }
    /// Python: `must_raise_exceptions`
    pub fn must_raise_exceptions(self, k: impl IntoIterator<Item = ErrorKind>) -> Self {
        self.map_opts(|o| o.must_raise_exceptions(k))
    }
    /// Python: `max_retry`
    pub fn max_retry(self, n: usize) -> Self {
        self.map_opts(|o| o.max_retry(n))
    }
    /// Python: `retry_wait`
    pub fn retry_wait(self, d: Duration) -> Self {
        self.map_opts(|o| o.retry_wait(d))
    }
    /// Python: `create_error_logs`
    pub fn create_error_logs(self, b: bool) -> Self {
        self.map_opts(|o| o.create_error_logs(b))
    }
    /// Per-item timeout (extension).
    pub fn timeout(self, d: Duration) -> Self {
        self.map_opts(|o| o.timeout(d))
    }

    /// Python: `wrapper(data)` — a JSON array is processed item by item and returns an array;
    /// anything else is wrapped, run, and the single result returned.
    pub async fn run(&self, data: impl Serialize) -> Result<Value> {
        self.run_with(data, self.inner.opts.clone()).await
    }

    /// Python: `wrapper()` using the `data` option.
    pub async fn run_default_data(&self) -> Result<Value> {
        let d = self
            .inner
            .opts
            .data
            .as_ref()
            .map(|d| d.resolve(&Value::Null))
            .unwrap_or(Value::Null);
        self.run(d).await
    }

    /// Python: `wrapper(data, **kwargs)` — run with call-level option overrides.
    pub async fn run_with(&self, data: impl Serialize, opts: TaskOptions) -> Result<Value> {
        self.run_inner(serde_json::to_value(data)?, opts, true)
            .await
    }

    async fn run_inner(&self, data: Value, opts: TaskOptions, write: bool) -> Result<Value> {
        print_running();
        let opts = Arc::new(opts);
        let (items, return_first) = match &data {
            Value::Array(a) => (a.clone(), false),
            other => (vec![other.clone()], true),
        };

        let workers = opts
            .parallel
            .as_ref()
            .map(|p| p.resolve(&data))
            .unwrap_or(0);
        let n = if workers <= 1 {
            1
        } else {
            items.len().min(workers)
        };

        let results: Vec<Value> = if n <= 1 {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(self.run_task(item, &opts).await?);
            }
            out
        } else {
            if opts.parallel.as_ref().is_some_and(Dyn::is_fn) {
                println!("Running {n} Requests in Parallel");
            }
            let this = self.clone();
            let o = opts.clone();
            bounded_map(items, n, move |item| {
                let this = this.clone();
                let o = o.clone();
                async move { this.run_task(item, &o).await }
            })
            .await?
        };

        let final_value = if return_first {
            results.into_iter().next().unwrap_or(Value::Null)
        } else {
            Value::Array(results)
        };
        if write {
            self.write_output_blocking(&opts, data, final_value.clone())
                .await?;
        }
        Ok(final_value)
    }

    async fn write_output_blocking(
        &self,
        opts: &TaskOptions,
        data: Value,
        result: Value,
    ) -> Result<()> {
        let output = opts.output.clone();
        let formats = opts.output_formats.clone();
        let name = self.inner.name.clone();
        tokio::task::spawn_blocking(move || {
            write_output(&output, formats.as_deref(), &data, &result, &name)
        })
        .await
        .map_err(|e| Error::Runtime(e.to_string()))?
    }

    /// Python: `run_task(data, retry_attempt)`, as a loop instead of recursion.
    async fn run_task(&self, data: Value, o: &TaskOptions) -> Result<Value> {
        let storage: Arc<dyn CacheStorage> = o
            .cache_storage
            .clone()
            .unwrap_or_else(|| Arc::new(FileCacheStorage));
        let name = self.inner.name.as_str();
        let metadata = o.metadata.clone().unwrap_or(Value::Null);
        let mut attempt = 0usize;
        loop {
            if o.cache == CacheMode::On {
                if let Some(hit) = storage.get(name, &data, o.expires_in).await? {
                    return Ok(hit);
                }
            }

            let attempt_result: Result<Value> = async {
                let fut = (self.inner.handler)(data.clone(), metadata.clone());
                let out = match o.timeout {
                    Some(t) => tokio::time::timeout(t, fut)
                        .await
                        .map_err(|_| Error::Runtime(format!("Task timed out after {t:?}")))??,
                    None => fut.await?,
                };
                if matches!(o.cache, CacheMode::On | CacheMode::Refresh) {
                    if out.dont_cache {
                        storage.delete(name, &data).await?;
                    } else {
                        storage.put(name, &data, &out.value).await?;
                    }
                }
                Ok(out.value)
            }
            .await;

            let mut error = match attempt_result {
                Ok(v) => return Ok(v),
                Err(e) => e,
            };

            // NotFoundException (raise_maximum_1_time): raise once, skip retries.
            if let Error::NotFound {
                raised_once,
                raise_maximum_1_time,
                ..
            } = &mut error
            {
                if !*raised_once {
                    if *raise_maximum_1_time {
                        *raised_once = true;
                    }
                    return Err(error);
                }
            }
            if o.must_raise_exceptions.contains(&error.kind()) {
                if o.create_error_logs {
                    save_logs(&error).await;
                }
                return Err(error);
            }

            if o.max_retry.is_some_and(|m| m > attempt) {
                eprintln!("{error:?}");
                if let Some(w) = o.retry_wait.filter(|w| !w.is_zero()) {
                    let secs = if w.subsec_nanos() == 0 {
                        w.as_secs().to_string()
                    } else {
                        w.as_secs_f64().to_string()
                    };
                    println!("Waiting for {secs} seconds");
                    tokio::time::sleep(w).await;
                }
                attempt += 1;
                continue;
            }

            if !o.raise_exception {
                eprintln!("{error:?}");
            }
            println!("Task failed for input: {}", display_input(&data));
            if o.create_error_logs {
                save_logs(&error).await;
            }
            if !is_production() {
                if o.raise_exception {
                    eprintln!("{error:?}");
                }
                if !o.close_on_crash {
                    let beep = o.beep;
                    let _ = tokio::task::spawn_blocking(move || {
                        beep_input(
                            "We've paused the browser to help you debug. Press 'Enter' to close.",
                            beep,
                        )
                    })
                    .await;
                }
            }
            if o.raise_exception {
                return Err(error);
            }
            return Ok(Value::Null);
        }
    }

    /// Python: `run_async=True` — start in the background; poll with [`AsyncResult::is_completed`].
    pub fn run_async(&self, data: impl Serialize) -> Result<AsyncResult> {
        let data = serde_json::to_value(data)?;
        let this = self.clone();
        let completed = Arc::new(AtomicBool::new(false));
        let flag = completed.clone();
        let handle = tokio::spawn(async move {
            let r = this.run_inner(data, this.inner.opts.clone(), true).await;
            flag.store(true, Ordering::SeqCst);
            r
        });
        Ok(AsyncResult { handle, completed })
    }

    /// Python: `async_queue=True` — returns a queue; `put(items)` then `get()`.
    pub fn async_queue(&self) -> AsyncQueue {
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let this = self.clone();
        let worker = tokio::spawn(async move {
            let mut original: Vec<Value> = Vec::new();
            let mut results: Vec<Value> = Vec::new();
            while let Some(item) = rx.recv().await {
                let is_list = item.is_array();
                match &item {
                    Value::Array(a) => original.extend(a.iter().cloned()),
                    other => original.push(other.clone()),
                }
                let r = this.run_inner(item, this.inner.opts.clone(), false).await?;
                match r {
                    Value::Array(a) if is_list => results.extend(a),
                    other => results.push(other),
                }
            }
            // Python `flatten`: one level.
            let flat: Vec<Value> = results
                .into_iter()
                .flat_map(|v| match v {
                    Value::Array(a) => a,
                    other => vec![other],
                })
                .collect();
            let flat_v = Value::Array(flat.clone());
            this.write_output_blocking(&this.inner.opts, Value::Array(original), flat_v)
                .await?;
            Ok(flat)
        });
        AsyncQueue {
            tx: Some(tx),
            seen: Mutex::new(HashSet::new()),
            worker: Some(worker),
        }
    }
}

async fn save_logs(error: &Error) {
    let text = format!("{error:?}\n{error}\n");
    let _ = tokio::task::spawn_blocking(move || save_error_logs(&text)).await;
}

/// Python: `AsyncResult` (`.get()` and `.is_completed()`).
pub struct AsyncResult {
    handle: JoinHandle<Result<Value>>,
    completed: Arc<AtomicBool>,
}

impl AsyncResult {
    /// Python: `.is_completed()`
    pub fn is_completed(&self) -> bool {
        self.completed.load(Ordering::SeqCst)
    }
    /// Python: `.get()` — wait for the result.
    pub async fn get(self) -> Result<Value> {
        self.handle
            .await
            .map_err(|e| Error::Runtime(e.to_string()))?
    }
}

/// Python: `AsyncQueueResult` (`.put(items)` deduplicated by value, `.get()`).
pub struct AsyncQueue {
    tx: Option<mpsc::UnboundedSender<Value>>,
    seen: Mutex<HashSet<String>>,
    worker: Option<JoinHandle<Result<Vec<Value>>>>,
}

impl AsyncQueue {
    /// Python: `.put(items)`. Items already seen (by value) are dropped.
    /// Errors after [`AsyncQueue::get`] was called.
    pub fn put(&self, items: impl Serialize) -> Result<()> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| Error::Runtime("Cannot put items after get() was called".into()))?;
        let items = serde_json::to_value(items)?;
        let mut seen = self.seen.lock().unwrap();
        let mut keep = |v: &Value| seen.insert(py_json_dumps(v));
        let to_send = match items {
            Value::Array(a) => Value::Array(a.into_iter().filter(|v| keep(v)).collect()),
            single => {
                if keep(&single) {
                    single
                } else {
                    return Ok(());
                }
            }
        };
        if matches!(&to_send, Value::Array(a) if a.is_empty()) {
            return Ok(());
        }
        tx.send(to_send)
            .map_err(|_| Error::Runtime("queue worker has stopped".into()))
    }

    /// Python: `.get()` — finish, join, and return the flattened results.
    pub async fn get(&mut self) -> Result<Vec<Value>> {
        self.tx.take();
        match self.worker.take() {
            Some(w) => w.await.map_err(|e| Error::Runtime(e.to_string()))?,
            None => Err(Error::Runtime("get() was already called".into())),
        }
    }
}
