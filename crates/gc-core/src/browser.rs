//! Python: `@browser` (`browser_decorator.py`). One options struct plus a runner; the macro sugar
//! comes in Phase 7.
//!
//! Differences that matter are listed in PARITY.md. Semantics copied from `wrapper_browser` / `run_task`:
//! cache hit returns without launching Chrome, a list `proxy` is cycled round-robin per call, retries
//! use a fresh driver with `retry_attempt` / `is_retry` / `is_last_retry` set, `reuse_driver` pools
//! drivers on the scraper, and the final failure saves error logs (page + screenshot) and pauses for
//! debugging unless in production.

use crate::cache::{Cache, CacheMode, CacheStorage, FileCacheStorage};
use crate::dyn_opt::Dyn;
use crate::error_logs::save_error_logs_for_driver;
use crate::output::{write_output, OutputSpec};
use crate::runner::{print_running, run_items, AsyncQueue, AsyncResult, BoxFuture};
use crate::task::{IntoTaskOutput, TaskOutput};
use gc_driver::{Driver, DriverConfig, UserAgent, WindowSize};
use gc_proxy::ProxyTimeline;
use gc_stealth::WebRtcPolicy;
use gc_utils::env::is_production;
use gc_utils::{py_json_dumps, Error, ErrorKind, Format, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// `proxy=fn(data)` callback.
pub type ProxyFn = Arc<dyn Fn(&Value) -> Option<String> + Send + Sync>;

/// Python: the `proxy` option — `str | list | fn(data)`. (The Proxy Timeline variant arrives in Phase 4.)
#[derive(Clone, Default)]
pub enum ProxySource {
    #[default]
    None,
    Single(String),
    /// Cycled round-robin within one call (`itertools.cycle`).
    List(Vec<String>),
    /// `proxy=fn(data)`; return `None` for "no proxy".
    Fn(ProxyFn),
    /// A shared [`ProxyTimeline`]: a proxy is leased per item, outcomes feed back, bans rotate.
    Timeline(Arc<ProxyTimeline>),
}

impl ProxySource {
    pub fn single(p: impl Into<String>) -> Self {
        ProxySource::Single(p.into())
    }
    pub fn list<S: Into<String>>(l: impl IntoIterator<Item = S>) -> Self {
        ProxySource::List(l.into_iter().map(Into::into).collect())
    }
    pub fn from_fn(f: impl Fn(&Value) -> Option<String> + Send + Sync + 'static) -> Self {
        ProxySource::Fn(Arc::new(f))
    }
    /// Load `proxies.toml` into a timeline source. (Needs `?`: it can fail on a bad file.)
    pub fn timeline(path: impl AsRef<std::path::Path>) -> Result<Self> {
        Ok(ProxySource::Timeline(ProxyTimeline::from_toml_file(path)?))
    }
    pub(crate) fn next(&self, data: &Value, cycle: &AtomicUsize) -> Option<String> {
        match self {
            ProxySource::Timeline(_) => None, // handled through a lease, see `Browser::driver_config`
            ProxySource::None => None,
            ProxySource::Single(p) => Some(p.clone()),
            ProxySource::List(l) if l.is_empty() => None,
            ProxySource::List(l) => Some(l[cycle.fetch_add(1, Ordering::SeqCst) % l.len()].clone()),
            ProxySource::Fn(f) => f(data),
        }
    }
}

/// Python: `create_driver` — a factory receiving the computed driver settings.
pub type DriverFactory = Arc<dyn Fn(DriverConfig) -> BoxFuture<Result<Driver>> + Send + Sync>;

/// Every `@browser` option (Python names). All overridable per call with [`Browser::run_with`].
#[derive(Clone)]
pub struct BrowserOptions {
    pub parallel: Option<Dyn<usize>>,
    pub data: Option<Dyn<Value>>,
    pub metadata: Option<Value>,
    pub cache: CacheMode,
    pub expires_in: Option<Duration>,
    pub cache_storage: Option<Arc<dyn CacheStorage>>,
    pub block_images: bool,
    pub block_images_and_css: bool,
    pub window_size: Option<Dyn<WindowSize>>,
    pub tiny_profile: bool,
    pub wait_for_complete_page_load: bool,
    pub add_arguments: Option<Dyn<Vec<String>>>,
    pub remove_default_browser_check_argument: bool,
    pub chrome_executable_path: Option<String>,
    pub extensions: Option<Dyn<Vec<String>>>,
    pub lang: Option<Dyn<String>>,
    pub headless: Dyn<bool>,
    pub enable_xvfb_virtual_display: bool,
    pub beep: bool,
    pub close_on_crash: bool,
    pub profile: Option<Dyn<String>>,
    pub proxy: ProxySource,
    pub user_agent: Option<Dyn<UserAgent>>,
    pub reuse_driver: bool,
    pub output: OutputSpec,
    pub output_formats: Option<Vec<Format>>,
    pub raise_exception: bool,
    pub must_raise_exceptions: Vec<ErrorKind>,
    pub max_retry: Option<usize>,
    pub retry_wait: Option<Duration>,
    pub create_error_logs: bool,
    pub create_driver: Option<DriverFactory>,
    pub host: Option<String>,
    pub port: Option<u16>,
    /// WebRTC leak policy (default `ProxyOnly`).
    pub webrtc: WebRtcPolicy,
    /// Match timezone/locale/geolocation to the proxy exit. `None` = on when a proxy is set.
    pub geo_sync: Option<bool>,
    /// Human-behaviour extensions (typing, wheel scrolling, idle jitter, ...). Default: Python parity (§4.4.5).
    pub human: gc_driver::HumanProfile,
    /// Start every browser with human mode on (Python: `driver.enable_human_mode()`).
    pub human_mode: bool,
    /// Draw the red cursor dot while the human mouse moves. `None` = on when not headless.
    pub show_cursor: Option<bool>,
    /// What every navigation does about Cloudflare unless the call says otherwise (default `Off`, §4.3.3).
    pub cloudflare: gc_driver::CloudflareMode,
    /// Errors that mean "this proxy is burned" (besides Cloudflare detection): the timeline bans the
    /// proxy and the retry gets a different one.
    pub ban_errors: Vec<ErrorKind>,
    /// Per-item timeout (geo-crawler extension; `None` = Python behaviour).
    pub timeout: Option<Duration>,
}

impl Default for BrowserOptions {
    fn default() -> Self {
        Self {
            parallel: None,
            data: None,
            metadata: None,
            cache: CacheMode::Off,
            expires_in: None,
            cache_storage: None,
            block_images: false,
            block_images_and_css: false,
            window_size: None,
            tiny_profile: false,
            wait_for_complete_page_load: true,
            add_arguments: None,
            remove_default_browser_check_argument: false,
            chrome_executable_path: None,
            extensions: None,
            lang: None,
            headless: Dyn::Value(false),
            enable_xvfb_virtual_display: false,
            beep: false,
            close_on_crash: false,
            profile: None,
            proxy: ProxySource::None,
            user_agent: None,
            reuse_driver: false,
            output: OutputSpec::Default,
            output_formats: None,
            raise_exception: false,
            must_raise_exceptions: vec![],
            max_retry: None,
            retry_wait: None,
            create_error_logs: true,
            create_driver: None,
            host: None,
            port: None,
            webrtc: WebRtcPolicy::default(),
            geo_sync: None,
            human: gc_driver::HumanProfile::parity(),
            human_mode: false,
            show_cursor: None,
            cloudflare: gc_driver::CloudflareMode::Off,
            ban_errors: vec![],
            timeout: None,
        }
    }
}

/// Generates `name(value)` and `name_fn(|data| value)` for `Option<Dyn<T>>` fields.
macro_rules! dyn_setters {
    ($($(#[$m:meta])* $name:ident, $name_fn:ident : $ty:ty => $field:ident;)*) => {
        $(
            $(#[$m])*
            pub fn $name(mut self, v: $ty) -> Self { self.$field = Some(Dyn::Value(v)); self }
            #[doc = concat!("Like [`Self::", stringify!($name), "`] but computed from the input item.")]
            pub fn $name_fn(mut self, f: impl Fn(&Value) -> $ty + Send + Sync + 'static) -> Self {
                self.$field = Some(Dyn::from_fn(f)); self
            }
        )*
    };
}
macro_rules! plain_setters {
    ($($(#[$m:meta])* $name:ident : $ty:ty => $field:ident = $conv:expr;)*) => {
        $( $(#[$m])* pub fn $name(mut self, v: $ty) -> Self { self.$field = $conv(v); self } )*
    };
}

impl BrowserOptions {
    dyn_setters! {
        /// Python: `window_size`
        window_size, window_size_fn: WindowSize => window_size;
        /// Python: `add_arguments` (list, or fn(data) -> list)
        add_arguments, add_arguments_fn: Vec<String> => add_arguments;
        /// Python: `extensions`
        extensions, extensions_fn: Vec<String> => extensions;
        /// Python: `lang`
        lang, lang_fn: String => lang;
        /// Python: `profile`
        profile, profile_fn: String => profile;
        /// Python: `user_agent`
        user_agent, user_agent_fn: UserAgent => user_agent;
    }
    plain_setters! {
        /// Python: `parallel=<int>`
        parallel: usize => parallel = |v| Some(Dyn::Value(v));
        /// Python: `data=<value>`
        data: Value => data = |v| Some(Dyn::Value(v));
        /// Python: `metadata`
        metadata: Value => metadata = Some;
        /// Python: `expires_in`
        expires_in: Duration => expires_in = Some;
        /// Python: `cache_storage`
        cache_storage: Arc<dyn CacheStorage> => cache_storage = Some;
        /// Python: `block_images`
        block_images: bool => block_images = |v| v;
        /// Python: `block_images_and_css`
        block_images_and_css: bool => block_images_and_css = |v| v;
        /// Python: `tiny_profile`
        tiny_profile: bool => tiny_profile = |v| v;
        /// Python: `wait_for_complete_page_load` (default `true`)
        wait_for_complete_page_load: bool => wait_for_complete_page_load = |v| v;
        /// Python: `remove_default_browser_check_argument`
        remove_default_browser_check_argument: bool => remove_default_browser_check_argument = |v| v;
        /// Python: `chrome_executable_path`
        chrome_executable_path: String => chrome_executable_path = Some;
        /// Python: `headless=<bool>`
        headless: bool => headless = Dyn::Value;
        /// Python: `enable_xvfb_virtual_display`
        enable_xvfb_virtual_display: bool => enable_xvfb_virtual_display = |v| v;
        /// Python: `beep`
        beep: bool => beep = |v| v;
        /// Python: `close_on_crash`
        close_on_crash: bool => close_on_crash = |v| v;
        /// Python: `proxy`
        proxy: ProxySource => proxy = |v| v;
        /// Python: `reuse_driver`
        reuse_driver: bool => reuse_driver = |v| v;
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
        /// Python: `host`
        host: String => host = Some;
        /// Python: `port`
        port: u16 => port = Some;
        /// WebRTC leak policy (extension, §5.1)
        webrtc: WebRtcPolicy => webrtc = |v| v;
        /// Geo-sync on/off (extension, §5.2)
        geo_sync: bool => geo_sync = Some;
        /// Human-behaviour profile (extension, §4.4.5)
        human: gc_driver::HumanProfile => human = |v| v;
        /// Start with human mode on (extension)
        human_mode: bool => human_mode = |v| v;
        /// Draw the cursor overlay (extension)
        show_cursor: bool => show_cursor = Some;
        /// Cloudflare handling for every navigation (extension, §4.3.3)
        cloudflare: gc_driver::CloudflareMode => cloudflare = |v| v;
        /// Per-item timeout (extension).
        timeout: Duration => timeout = Some;
    }
    /// Error kinds that ban the leased proxy (extension, §6.2).
    pub fn ban_errors(mut self, k: impl IntoIterator<Item = ErrorKind>) -> Self {
        self.ban_errors = k.into_iter().collect();
        self
    }
    /// Python: `cache=True|False|"REFRESH"` (accepts `bool` or [`CacheMode`]).
    pub fn cache(mut self, m: impl Into<CacheMode>) -> Self {
        self.cache = m.into();
        self
    }
    /// Python: `headless=fn(data)`
    pub fn headless_fn(mut self, f: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Self {
        self.headless = Dyn::from_fn(f);
        self
    }
    /// Python: `parallel=<fn>` — prints `Running {n} Browsers in Parallel`.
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
    pub fn output_name(mut self, n: impl Into<String>) -> Self {
        self.output = OutputSpec::Name(n.into());
        self
    }
    /// Python: `output=fn(data, result)`
    pub fn output_fn(mut self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Self {
        self.output = OutputSpec::Func(Arc::new(f));
        self
    }
    /// Python: `output_formats`
    pub fn output_formats(mut self, f: impl IntoIterator<Item = Format>) -> Self {
        self.output_formats = Some(f.into_iter().collect());
        self
    }
    /// Python: `must_raise_exceptions`
    pub fn must_raise_exceptions(mut self, k: impl IntoIterator<Item = ErrorKind>) -> Self {
        self.must_raise_exceptions = k.into_iter().collect();
        self
    }
    /// Python: `create_driver`
    pub fn create_driver<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(DriverConfig) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Driver>> + Send + 'static,
    {
        self.create_driver = Some(Arc::new(move |c| Box::pin(f(c))));
        self
    }
}

// ---------- scraper function plumbing ----------

type DriverFut<'a> = Pin<Box<dyn Future<Output = Result<TaskOutput>> + Send + 'a>>;
type Handler = Arc<dyn for<'a> Fn(&'a Driver, Value, Value) -> DriverFut<'a> + Send + Sync>;

fn handler_from<C>(c: C) -> Handler
where
    C: for<'a> Fn(&'a Driver, Value, Value) -> DriverFut<'a> + Send + Sync + 'static,
{
    Arc::new(c)
}

/// `async fn f(driver: &Driver, data: D) -> Result<R>`. The helper trait lets a function that
/// borrows the driver be stored (the future borrows `'a`).
pub trait ScrapeFn<'a, D, R>: Send + Sync + 'static {
    type Fut: Future<Output = Result<R>> + Send + 'a;
    fn call(&self, driver: &'a Driver, data: D) -> Self::Fut;
}
impl<'a, F, Fut, D, R> ScrapeFn<'a, D, R> for F
where
    F: Fn(&'a Driver, D) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<R>> + Send + 'a,
{
    type Fut = Fut;
    fn call(&self, driver: &'a Driver, data: D) -> Fut {
        self(driver, data)
    }
}

/// Like [`ScrapeFn`] for scrapers that also take `metadata`.
pub trait ScrapeMetaFn<'a, D, M, R>: Send + Sync + 'static {
    type Fut: Future<Output = Result<R>> + Send + 'a;
    fn call(&self, driver: &'a Driver, data: D, metadata: M) -> Self::Fut;
}
impl<'a, F, Fut, D, M, R> ScrapeMetaFn<'a, D, M, R> for F
where
    F: Fn(&'a Driver, D, M) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<R>> + Send + 'a,
{
    type Fut = Fut;
    fn call(&self, driver: &'a Driver, data: D, metadata: M) -> Fut {
        self(driver, data, metadata)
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
    opts: BrowserOptions,
    pool: Arc<Mutex<Vec<Driver>>>,
}

/// A `@browser`-style scraper.
///
/// ```no_run
/// # use gc_core::Browser;
/// # use gc_driver::Driver;
/// # use serde_json::{json, Value};
/// async fn scrape_heading(driver: &Driver, url: String) -> gc_utils::Result<Value> {
///     driver.get(&url).await?;
///     Ok(json!({ "heading": driver.get_text("h1", Some(4.0)).await? }))
/// }
/// # async fn demo() -> gc_utils::Result<()> {
/// let scraper = Browser::scraper(scrape_heading).parallel(4).block_images(true).max_retry(3);
/// let results = scraper.run(vec!["https://a.com", "https://b.com"]).await?;
/// scraper.close().await;
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct Browser {
    inner: Arc<Inner>,
}

impl Browser {
    /// Wrap `async fn(driver: &Driver, data: D) -> Result<R>`. The cache namespace / output filename
    /// is the function's name; override with [`Browser::named`] (needed for closures).
    pub fn scraper<D, R, F>(f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: IntoTaskOutput,
        F: for<'a> ScrapeFn<'a, D, R>,
    {
        Self::named(last_segment(std::any::type_name::<F>()), f)
    }

    /// [`Browser::scraper`] with an explicit name.
    pub fn named<D, R, F>(name: impl Into<String>, f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: IntoTaskOutput,
        F: for<'a> ScrapeFn<'a, D, R>,
    {
        let h = handler_from(
            move |driver, data, _meta| match serde_json::from_value::<D>(data) {
                Ok(d) => {
                    let fut = f.call(driver, d);
                    Box::pin(async move { fut.await.map(IntoTaskOutput::into_task_output) })
                }
                Err(e) => Box::pin(async move { Err(Error::Json(e)) }),
            },
        );
        Self::from_handler(name.into(), h)
    }

    /// For closures: the driver is passed by value (a cheap shared handle), so the returned future
    /// does not borrow it. `Browser::owned("name", |driver, url: String| async move { ... })`.
    pub fn owned<D, R, F, Fut>(name: impl Into<String>, f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        R: IntoTaskOutput,
        F: Fn(Driver, D) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
    {
        let h = handler_from(
            move |driver, data, _meta| match serde_json::from_value::<D>(data) {
                Ok(d) => {
                    let fut = f(driver.clone(), d);
                    Box::pin(async move { fut.await.map(IntoTaskOutput::into_task_output) })
                }
                Err(e) => Box::pin(async move { Err(Error::Json(e)) }),
            },
        );
        Self::from_handler(name.into(), h)
    }

    /// Python: scraper taking `(driver, data, metadata)`.
    pub fn scraper_with_metadata<D, M, R, F>(f: F) -> Self
    where
        D: DeserializeOwned + Send + 'static,
        M: DeserializeOwned + Send + 'static,
        R: IntoTaskOutput,
        F: for<'a> ScrapeMetaFn<'a, D, M, R>,
    {
        let name = last_segment(std::any::type_name::<F>());
        let h = handler_from(move |driver, data, meta| {
            match (
                serde_json::from_value::<D>(data),
                serde_json::from_value::<M>(meta),
            ) {
                (Ok(d), Ok(m)) => {
                    let fut = f.call(driver, d, m);
                    Box::pin(async move { fut.await.map(IntoTaskOutput::into_task_output) })
                }
                (Err(e), _) | (_, Err(e)) => Box::pin(async move { Err(Error::Json(e)) }),
            }
        });
        Self::from_handler(name, h)
    }

    fn from_handler(name: String, handler: Handler) -> Self {
        Self {
            inner: Arc::new(Inner {
                name,
                handler,
                opts: BrowserOptions::default(),
                pool: Arc::default(),
            }),
        }
    }

    /// Override the function name used for the cache folder / output filename.
    pub fn name(self, name: impl Into<String>) -> Self {
        let i = &*self.inner;
        Self {
            inner: Arc::new(Inner {
                name: name.into(),
                handler: i.handler.clone(),
                opts: i.opts.clone(),
                pool: i.pool.clone(),
            }),
        }
    }

    /// Replace all options (the driver pool is kept).
    pub fn with_options(self, opts: BrowserOptions) -> Self {
        let i = &*self.inner;
        Self {
            inner: Arc::new(Inner {
                name: i.name.clone(),
                handler: i.handler.clone(),
                opts,
                pool: i.pool.clone(),
            }),
        }
    }

    /// Apply a change to the options: `scraper.configure(|o| o.parallel(4).headless(true))`.
    pub fn configure(self, f: impl FnOnce(BrowserOptions) -> BrowserOptions) -> Self {
        let o = f(self.inner.opts.clone());
        self.with_options(o)
    }

    /// The function name (cache namespace).
    pub fn fn_name(&self) -> &str {
        &self.inner.name
    }

    /// Current options.
    pub fn options(&self) -> &BrowserOptions {
        &self.inner.opts
    }

    /// Python: `scraper.close()` — close every pooled (`reuse_driver`) Chrome.
    pub async fn close(&self) {
        close_pool(&self.inner.pool).await;
    }

    /// Number of idle drivers in the `reuse_driver` pool.
    pub fn pooled_drivers(&self) -> usize {
        self.inner.pool.lock().unwrap().len()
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
    pub async fn run_with(&self, data: impl Serialize, opts: BrowserOptions) -> Result<Value> {
        self.run_inner(serde_json::to_value(data)?, opts, true)
            .await
    }

    async fn run_inner(&self, data: Value, opts: BrowserOptions, write: bool) -> Result<Value> {
        print_running();
        let opts = Arc::new(opts);
        let cycle = Arc::new(AtomicUsize::new(0));
        let (this, o, c) = (self.clone(), opts.clone(), cycle.clone());
        let result = run_items(&data, opts.parallel.as_ref(), "Browsers", move |item| {
            let (this, o, c) = (this.clone(), o.clone(), c.clone());
            async move { this.run_task(item, &o, &c).await }
        })
        .await?;
        if !opts.reuse_driver {
            close_pool(&self.inner.pool).await;
        }
        if write {
            self.write_output_blocking(&opts, data, result.clone())
                .await?;
        }
        Ok(result)
    }

    async fn write_output_blocking(
        &self,
        o: &BrowserOptions,
        data: Value,
        result: Value,
    ) -> Result<()> {
        let (output, formats, name) = (
            o.output.clone(),
            o.output_formats.clone(),
            self.inner.name.clone(),
        );
        tokio::task::spawn_blocking(move || {
            write_output(&output, formats.as_deref(), &data, &result, &name)
        })
        .await
        .map_err(|e| Error::Runtime(e.to_string()))?
    }

    /// Python: evaluate every `fn(data)` option and build the `Driver(...)` arguments.
    fn driver_config(
        &self,
        o: &BrowserOptions,
        data: &Value,
        cycle: &AtomicUsize,
    ) -> Result<DriverConfig> {
        let session = match &o.proxy {
            ProxySource::Timeline(tl) => Some(tl.session(&self.inner.name, &Cache::hash(data))?),
            _ => None,
        };
        Ok(DriverConfig {
            webrtc: o.webrtc,
            geo_sync: o.geo_sync,
            human: o.human.clone(),
            human_mode: o.human_mode,
            show_cursor: o.show_cursor,
            cloudflare: o.cloudflare.clone(),
            cloudflare_timings: gc_driver::CloudflareTimings::default(),
            proxy_session: session,
            headless: o.headless.resolve(data),
            enable_xvfb_virtual_display: o.enable_xvfb_virtual_display,
            proxy: o.proxy.next(data, cycle),
            profile: o.profile.as_ref().map(|p| p.resolve(data)),
            tiny_profile: o.tiny_profile,
            block_images: o.block_images,
            block_images_and_css: o.block_images_and_css,
            wait_for_complete_page_load: o.wait_for_complete_page_load,
            chrome_executable_path: o.chrome_executable_path.clone(),
            extensions: o
                .extensions
                .as_ref()
                .map(|e| e.resolve(data))
                .unwrap_or_default(),
            arguments: o
                .add_arguments
                .as_ref()
                .map(|a| a.resolve(data))
                .unwrap_or_default(),
            remove_default_browser_check_argument: o.remove_default_browser_check_argument,
            user_agent: o.user_agent.as_ref().map(|u| u.resolve(data)),
            window_size: o.window_size.as_ref().map(|w| w.resolve(data)),
            lang: o.lang.as_ref().map(|l| l.resolve(data)),
            beep: o.beep,
            host: o.host.clone(),
            port: o.port,
        })
    }

    /// Python: `run_task(data, retry_attempt)`, as a loop instead of recursion.
    async fn run_task(
        &self,
        data: Value,
        o: &BrowserOptions,
        cycle: &AtomicUsize,
    ) -> Result<Value> {
        let storage: Arc<dyn CacheStorage> = o
            .cache_storage
            .clone()
            .unwrap_or_else(|| Arc::new(FileCacheStorage));
        let name = self.inner.name.as_str();
        let metadata = o.metadata.clone().unwrap_or(Value::Null);
        let mut attempt = 0usize;
        loop {
            // A cache hit returns without launching a browser.
            if o.cache == CacheMode::On {
                if let Some(hit) = storage.get(name, &data, o.expires_in).await? {
                    return Ok(hit);
                }
            }

            let pooled = if o.reuse_driver {
                self.inner.pool.lock().unwrap().pop()
            } else {
                None
            };
            let driver = match pooled {
                Some(d) => d,
                None => {
                    let cfg = self.driver_config(o, &data, cycle)?;
                    match &o.create_driver {
                        Some(f) => f(cfg).await?,
                        None => Driver::new(cfg).await?,
                    }
                }
            };

            if let Some(m) = o.max_retry {
                driver.config().retry.set(attempt, m <= attempt);
            }

            let step: Result<TaskOutput> = async {
                let fut = (self.inner.handler)(&driver, data.clone(), metadata.clone());
                let out = match o.timeout {
                    Some(t) => tokio::time::timeout(t, fut)
                        .await
                        .map_err(|_| Error::Runtime(format!("Task timed out after {t:?}")))??,
                    None => fut.await?,
                };
                Ok(out)
            }
            .await;

            let out = match step {
                Ok(out) => {
                    // Python closes (or pools) the driver *before* writing the cache.
                    // A pooled driver keeps its proxy lease until the pool is closed.
                    if !o.reuse_driver {
                        if let Some(s) = driver.proxy_session() {
                            s.success();
                        }
                    }
                    if o.reuse_driver {
                        driver.config().retry.set_is_new(false);
                        self.inner.pool.lock().unwrap().push(driver);
                    } else {
                        driver.close().await;
                    }
                    let cached: Result<()> = async {
                        if matches!(o.cache, CacheMode::On | CacheMode::Refresh) {
                            if out.dont_cache {
                                storage.delete(name, &data).await?;
                            } else {
                                storage.put(name, &data, &out.value).await?;
                            }
                        }
                        Ok(())
                    }
                    .await;
                    match cached {
                        Ok(()) => return Ok(out.value),
                        Err(e) => {
                            // Cache failure after the driver was released: treat like any scraper error
                            // but there is no driver to log from.
                            return Err(e);
                        }
                    }
                }
                Err(e) => e,
            };

            let mut error = out;
            report_proxy_outcome(&driver, &error, o);

            // NotFoundException: raised once, no retries.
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
                    driver.close().await;
                    return Err(error);
                }
            }
            if o.must_raise_exceptions.contains(&error.kind()) {
                if o.create_error_logs {
                    save_logs(&error, &driver).await;
                }
                driver.close().await;
                return Err(error);
            }

            if o.max_retry.is_some_and(|m| m > attempt) {
                eprintln!("{error:?}");
                driver.close().await;
                if let Some(w) = o.retry_wait.filter(|w| !w.is_zero()) {
                    // Python (browser): `print("Waiting for " + str(retry_wait))` — no "seconds".
                    let secs = if w.subsec_nanos() == 0 {
                        w.as_secs().to_string()
                    } else {
                        w.as_secs_f64().to_string()
                    };
                    println!("Waiting for {secs}");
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
                save_logs(&error, &driver).await;
            }
            if !o.close_on_crash && !is_production() {
                if o.headless.resolve(&data) {
                    driver.open_in_devtools();
                }
                if o.raise_exception {
                    eprintln!("{error:?}");
                }
                driver
                    .prompt("We've paused the browser to help you debug. Press 'Enter' to close.")
                    .await;
            }
            driver.close().await;
            if o.raise_exception {
                return Err(error);
            }
            return Ok(Value::Null);
        }
    }

    /// Python: `run_async=True` — start in the background.
    pub fn run_async(&self, data: impl Serialize) -> Result<AsyncResult> {
        let data = serde_json::to_value(data)?;
        let this = self.clone();
        Ok(AsyncResult::spawn(async move {
            this.run_inner(data, this.inner.opts.clone(), true).await
        }))
    }

    /// Python: `async_queue=True` — returns a queue; `put(items)` then `get()`.
    pub fn async_queue(&self) -> AsyncQueue {
        let (run_t, fin_t) = (self.clone(), self.clone());
        AsyncQueue::spawn(
            move |item| {
                let t = run_t.clone();
                Box::pin(async move { t.run_inner(item, t.inner.opts.clone(), false).await })
            },
            move |original, results| {
                let t = fin_t.clone();
                Box::pin(async move {
                    t.write_output_blocking(&t.inner.opts, original, results)
                        .await
                })
            },
        )
    }
}

/// Forwards `BrowserOptions` setters onto `Browser` so options chain like Python's decorator
/// arguments: `Browser::scraper(f).parallel(4).cache(true)`.
macro_rules! forward {
    ($($(#[$m:meta])* $name:ident ( $ty:ty );)*) => {
        impl Browser {
            $( $(#[$m])* pub fn $name(self, v: $ty) -> Self { self.configure(|o| o.$name(v)) } )*
        }
    };
}
forward! {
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
    /// Python: `block_images`
    block_images(bool);
    /// Python: `block_images_and_css`
    block_images_and_css(bool);
    /// Python: `window_size`
    window_size(WindowSize);
    /// Python: `tiny_profile`
    tiny_profile(bool);
    /// Python: `wait_for_complete_page_load`
    wait_for_complete_page_load(bool);
    /// Python: `add_arguments`
    add_arguments(Vec<String>);
    /// Python: `remove_default_browser_check_argument`
    remove_default_browser_check_argument(bool);
    /// Python: `chrome_executable_path`
    chrome_executable_path(String);
    /// Python: `extensions`
    extensions(Vec<String>);
    /// Python: `lang`
    lang(String);
    /// Python: `headless`
    headless(bool);
    /// Python: `enable_xvfb_virtual_display`
    enable_xvfb_virtual_display(bool);
    /// Python: `beep`
    beep(bool);
    /// Python: `close_on_crash`
    close_on_crash(bool);
    /// Python: `profile`
    profile(String);
    /// Python: `proxy`
    proxy(ProxySource);
    /// Python: `user_agent`
    user_agent(UserAgent);
    /// Python: `reuse_driver`
    reuse_driver(bool);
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
    /// Python: `host`
    host(String);
    /// Python: `port`
    port(u16);
    /// WebRTC leak policy (extension).
    webrtc(WebRtcPolicy);
    /// Geo-sync on/off (extension).
    geo_sync(bool);
    /// Human-behaviour profile (extension).
    human(gc_driver::HumanProfile);
    /// Start with human mode on (extension).
    human_mode(bool);
    /// Draw the cursor overlay (extension).
    show_cursor(bool);
    /// Cloudflare handling for every navigation (extension).
    cloudflare(gc_driver::CloudflareMode);
    /// Per-item timeout (extension).
    timeout(Duration);
}

impl Browser {
    /// Python: `cache=True|False|"REFRESH"` (accepts `bool` or [`CacheMode`]).
    pub fn cache(self, m: impl Into<CacheMode>) -> Self {
        self.configure(|o| o.cache(m))
    }
    /// Python: `output=None`
    pub fn no_output(self) -> Self {
        self.configure(BrowserOptions::no_output)
    }
    /// Python: `output="filename"`
    pub fn output_name(self, n: impl Into<String>) -> Self {
        self.configure(|o| o.output_name(n))
    }
    /// Python: `output=fn(data, result)`
    pub fn output_fn(self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Self {
        self.configure(|o| o.output_fn(f))
    }
    /// Python: `output_formats`
    pub fn output_formats(self, f: impl IntoIterator<Item = Format>) -> Self {
        self.configure(|o| o.output_formats(f))
    }
    /// Python: `must_raise_exceptions`
    pub fn must_raise_exceptions(self, k: impl IntoIterator<Item = ErrorKind>) -> Self {
        self.configure(|o| o.must_raise_exceptions(k))
    }
    /// Error kinds that ban the leased proxy (extension).
    pub fn ban_errors(self, k: impl IntoIterator<Item = ErrorKind>) -> Self {
        self.configure(|o| o.ban_errors(k))
    }
    /// Python: `parallel=<fn>`
    pub fn parallel_fn(self, f: impl Fn(&Value) -> usize + Send + Sync + 'static) -> Self {
        self.configure(|o| o.parallel_fn(f))
    }
    /// Python: `headless=fn(data)`
    pub fn headless_fn(self, f: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Self {
        self.configure(|o| o.headless_fn(f))
    }
    /// Python: `create_driver`
    pub fn create_driver<F, Fut>(self, f: F) -> Self
    where
        F: Fn(DriverConfig) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Driver>> + Send + 'static,
    {
        self.configure(|o| o.create_driver(f))
    }
}

/// Feed the attempt's failure back to the Proxy Timeline: Cloudflare detection (or a user-listed error) is a
/// ban — the proxy is benched and this item never gets it again — anything else is a plain failure.
fn report_proxy_outcome(driver: &Driver, error: &Error, o: &BrowserOptions) {
    if let Some(s) = driver.proxy_session() {
        if error.kind() == ErrorKind::CloudflareDetection || o.ban_errors.contains(&error.kind()) {
            s.banned_because(error);
        } else {
            s.failure(error);
        }
    }
}

async fn close_pool(pool: &Arc<Mutex<Vec<Driver>>>) {
    loop {
        let d = pool.lock().unwrap().pop();
        match d {
            Some(d) => {
                if let Some(s) = d.proxy_session() {
                    s.success(); // no-op if the lease already ended in a failure / ban
                }
                d.close().await
            }
            None => break,
        }
    }
}

async fn save_logs(error: &Error, driver: &Driver) {
    let text = format!("{error:?}\n{error}\n");
    if let Err(e) = save_error_logs_for_driver(&text, driver).await {
        eprintln!("Failed to save error logs: {e}");
    }
}
