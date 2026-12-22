//! Python: `Driver` in `botasaurus_driver/driver.py` (Phase 2 subset: launch, navigation, selectors,
//! click/type, text/attributes, JS, cookies, screenshots, close).

use crate::cloudflare::CloudflareMode;
use crate::config::{DriverConfig, ResolvedConfig};
use crate::element::Element;
use crate::http;
use crate::human::HumanShared;
use crate::launch::Browser;
use crate::tab::Tab;
use gc_cdp::Connection;
use gc_proxy::{GeoInfo, LocalProxy, ProxySession, Scheme, Upstream};
use gc_utils::{bt, Error, Result};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// Python: `Wait` constants (seconds).
pub struct Wait;
impl Wait {
    pub const SHORT: f64 = 4.0;
    pub const LONG: f64 = 8.0;
    pub const VERY_LONG: f64 = 16.0;
}

/// Python keyword arguments of `Driver.get` & friends.
#[derive(Debug, Clone)]
pub struct GetOptions {
    /// Python: `bypass_cloudflare` (`true`/`false` map to `Auto`/`Off`). `None` = the driver's `cloudflare` default.
    pub bypass_cloudflare: Option<CloudflareMode>,
    pub js_to_run_before_new_document: Option<String>,
    /// Seconds to sleep after navigation (prints `Sleeping for n seconds...`).
    pub wait: Option<f64>,
    pub timeout: f64,
}

impl GetOptions {
    /// Python: `bypass_cloudflare=...` (`true`/`false`, or any [`CloudflareMode`]).
    pub fn bypass(mut self, mode: impl Into<CloudflareMode>) -> Self {
        self.bypass_cloudflare = Some(mode.into());
        self
    }
}

impl Default for GetOptions {
    fn default() -> Self {
        Self {
            bypass_cloudflare: None,
            js_to_run_before_new_document: None,
            wait: None,
            timeout: 60.0,
        }
    }
}

struct Inner {
    config: Arc<ResolvedConfig>,
    browser: Browser,
    tab: RwLock<Tab>,
    closed: AtomicBool,
    /// Local auth-forwarding proxy Chrome talks to (when a credentialed / rotating proxy is used).
    local_proxy: Option<Arc<LocalProxy>>,
    /// Proxy Timeline session (lease) driving this browser.
    session: Option<Arc<ProxySession>>,
    /// Exit-IP location used for geo-sync.
    geo: Option<GeoInfo>,
    permissions_granted: AtomicBool,
    /// Human mode (cursor, profile) shared with every tab/element.
    human: Arc<HumanShared>,
    /// Overrides every child target (cross-site iframe, worker) must get before it runs (see `install_auto_attach`).
    child_overrides: Arc<std::sync::Mutex<Vec<(String, Value)>>>,
    /// Messages printed by the Cloudflare solver.
    cf_log: std::sync::Mutex<Vec<String>>,
    /// `has_accepted_google_cookies` (Python): consent is clicked once per driver.
    google_accepted: AtomicBool,
    /// `driver._native_fetch_name` (Python `prevent_fetch_spying`).
    native_fetch: std::sync::Mutex<Option<String>>,
    /// The proxy as the user gave it (credentials included) — a clearance is bound to this exit.
    proxy_url: Option<String>,
}

/// A running Chrome you can drive. Cheap to clone (shared handle).
#[derive(Clone)]
pub struct Driver {
    inner: Arc<Inner>,
}

fn url_host(origin: &str) -> String {
    origin
        .split("//")
        .nth(1)
        .unwrap_or("")
        .split(['/', ':'])
        .next()
        .unwrap_or("")
        .to_string()
}

fn iife(script: &str) -> String {
    format!("(() => {{ {script} }})()")
}

/// Python: `sleep_for_n_seconds`
pub async fn sleep_for_n_seconds(n: f64) {
    if n != 0.0 {
        if n.fract() == 0.0 {
            println!("Sleeping for {} seconds...", n as i64);
        } else {
            println!("Sleeping for {} seconds...", gc_utils::py_float_repr(n));
        }
        tokio::time::sleep(Duration::from_secs_f64(n)).await;
    }
}

impl Driver {
    /// Python: `Driver(headless=..., ...)` — launches Chrome and attaches to its first tab.
    pub async fn new(mut config: DriverConfig) -> Result<Driver> {
        // 1. Proxy: credentialed / SOCKS / rotating upstreams go through the local forwarder, so Chrome
        //    only ever sees `http://127.0.0.1:<port>`.
        let session = config.proxy_session.clone();
        let upstream = match &session {
            Some(s) => Some((*s.upstream()).clone()),
            None => config.proxy.as_deref().map(Upstream::parse).transpose()?,
        };
        let proxy_url = upstream.as_ref().map(|u| u.url_with_auth());
        let mut local_proxy: Option<Arc<LocalProxy>> = None;
        if let Some(u) = &upstream {
            if u.is_auth() || u.scheme == Scheme::Socks5 || session.is_some() {
                let lp = Arc::new(LocalProxy::start(u.clone()).await?);
                if let Some(s) = &session {
                    s.attach(lp.clone());
                }
                config.proxy = Some(lp.url());
                local_proxy = Some(lp);
            } else {
                config.proxy = Some(u.without_auth());
            }
        }

        // 2. Geo-sync: where does the proxy exit? (before launch, so `--lang` can match)
        let geo_on = config.geo_sync.unwrap_or(upstream.is_some());
        let geo = if geo_on {
            match gc_proxy::geo::lookup(upstream.as_ref()).await {
                Ok(g) => {
                    if let Some(s) = &session {
                        s.record_geo(&g);
                    }
                    Some(g)
                }
                Err(e) => {
                    eprintln!("geo-sync: could not look up the proxy's exit IP ({e}); timezone/locale are left unchanged");
                    None
                }
            }
        } else {
            None
        };
        if config.lang.is_none() {
            config.lang = geo
                .as_ref()
                .and_then(|g| gc_stealth::geo::locale_for_country(&g.country_code))
                .map(String::from);
        }

        // 3. Launch.
        let config = Arc::new(config.resolve()?);
        if let Some(w) = config.webrtc_warning {
            eprintln!("WARNING: {w}");
        }
        config.webrtc.apply_to_profile(&config.profile_directory)?;
        let browser = Browser::launch(config.clone()).await?;
        let tab = match Self::first_tab(&config).await {
            Ok(t) => t,
            Err(e) => {
                browser.close().await;
                return Err(e);
            }
        };
        let show_cursor = config.cfg.show_cursor.unwrap_or(!config.cfg.headless);
        let human = Arc::new(HumanShared::new(
            config.cfg.human.clone(),
            show_cursor,
            tab.clone(),
        ));
        let tab = tab.with_human(human.clone());
        let d = Driver {
            inner: Arc::new(Inner {
                config: config.clone(),
                browser,
                human,
                tab: RwLock::new(tab.clone()),
                closed: AtomicBool::new(false),
                local_proxy,
                session,
                geo,
                permissions_granted: AtomicBool::new(false),
                child_overrides: Arc::default(),
                cf_log: std::sync::Mutex::new(Vec::new()),
                google_accepted: AtomicBool::new(false),
                native_fetch: std::sync::Mutex::new(None),
                proxy_url,
            }),
        };
        let init = async {
            d.fix_tab(&tab).await?;
            if config.cfg.tiny_profile {
                d.load_tiny_profile().await?;
            }
            Result::Ok(())
        }
        .await;
        if let Err(e) = init {
            d.close().await;
            return Err(e);
        }
        if config.cfg.human_mode {
            d.enable_human_mode();
        }
        Ok(d)
    }

    /// The Proxy Timeline session driving this browser, if any. Call `.banned()` on it (or on its
    /// lease) when a site blocks this exit.
    pub fn proxy_session(&self) -> Option<Arc<ProxySession>> {
        self.inner.session.clone()
    }

    /// `http://127.0.0.1:<port>` of the local forwarder Chrome is using, if any.
    pub fn local_proxy_url(&self) -> Option<String> {
        self.inner.local_proxy.as_ref().map(|p| p.url())
    }

    /// The local forwarder (connection counters, upstream swap).
    pub fn local_proxy(&self) -> Option<&Arc<LocalProxy>> {
        self.inner.local_proxy.as_ref()
    }

    /// Where the proxy exits (geo-sync), if looked up.
    pub fn geo(&self) -> Option<&GeoInfo> {
        self.inner.geo.as_ref()
    }

    /// The resolved configuration (incl. `retry` state: `is_retry`, `retry_attempt`, `is_last_retry`).
    pub fn config(&self) -> &ResolvedConfig {
        &self.inner.config
    }

    /// The browser (pid, browser-level CDP connection).
    pub fn browser(&self) -> &Browser {
        &self.inner.browser
    }

    pub(crate) fn cf_log(&self) -> &std::sync::Mutex<Vec<String>> {
        &self.inner.cf_log
    }

    pub(crate) fn human(&self) -> &Arc<HumanShared> {
        &self.inner.human
    }

    /// Select `tab` and point the human mouse at it (mouse/keyboard events go to the top-level page).
    fn set_current_tab(&self, tab: Tab) {
        let tab = if tab.human.is_some() {
            tab
        } else {
            tab.with_human(self.inner.human.clone())
        };
        self.inner.human.set_page(&tab);
        *self.inner.tab.write().unwrap() = tab;
    }

    pub(crate) fn google_accepted(&self) -> &AtomicBool {
        &self.inner.google_accepted
    }

    pub(crate) fn native_fetch(&self) -> Option<String> {
        self.inner.native_fetch.lock().unwrap().clone()
    }

    pub(crate) fn set_native_fetch(&self, name: String) {
        *self.inner.native_fetch.lock().unwrap() = Some(name);
    }

    /// The currently selected tab.
    pub fn tab(&self) -> Tab {
        self.inner.tab.read().unwrap().clone()
    }

    async fn page_targets(config: &ResolvedConfig) -> Result<Vec<(String, String)>> {
        let list = http::get_json(&config.host, config.port, "/json/list").await?;
        Ok(list
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|t| t["type"] == "page")
                    .filter_map(|t| {
                        Some((
                            t["id"].as_str()?.to_string(),
                            t["webSocketDebuggerUrl"].as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn first_tab(config: &ResolvedConfig) -> Result<Tab> {
        for _ in 0..100 {
            if let Some((id, ws)) = Self::page_targets(config).await?.into_iter().next() {
                return Ok(Tab::new(Connection::connect(&ws).await?, id));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(Error::Driver("Chrome opened no page target".into()))
    }

    /// Python: `Browser.fix_browser` — strip `Headless` from the UA, apply image/CSS blocking.
    async fn fix_tab(&self, tab: &Tab) -> Result<()> {
        let c = &self.inner.config.cfg;
        let geo = self.inner.geo.as_ref();
        let locale = geo.and_then(|g| gc_stealth::geo::locale_for_country(&g.country_code));
        // Python `fix_browser`: strip "Headless" from the UA. We also add the matching Accept-Language when
        // geo-sync knows the country, and — unlike Python — matching `userAgentMetadata`: an override without
        // it wipes `navigator.userAgentData` (empty brands/platform), which is a glaring inconsistency.
        let custom_ua = self.inner.config.user_agent.clone();
        if c.headless || locale.is_some() || custom_ua.is_some() {
            // Read the real client hints first: they are gone once the override is in place.
            let real_hints = tab
                .evaluate(crate::hints::READ_HINTS_JS, None)
                .await
                .unwrap_or(Value::Null);
            let ua = tab.evaluate("return navigator.userAgent", None).await?;
            if let Some(ua) = ua.as_str() {
                let ua = ua.replace("Headless", "");
                let metadata = match &custom_ua {
                    Some(custom) => crate::hints::metadata_from_ua(custom),
                    None => crate::hints::metadata_from_real(&real_hints),
                };
                let mut p = json!({"userAgent": ua});
                if let Some(l) = locale {
                    p["acceptLanguage"] = json!(gc_stealth::geo::accept_language(l));
                }
                if let Some(m) = metadata {
                    p["userAgentMetadata"] = m;
                }
                if let Some(plat) = custom_ua
                    .as_deref()
                    .and_then(crate::hints::nav_platform_from_ua)
                {
                    p["platform"] = json!(plat);
                }
                self.override_on(tab, "Network.setUserAgentOverride", p)
                    .await?;
            }
        }
        if c.headless {
            // Headless reports an 800x600 screen even when the window is bigger, so `screen` is smaller than the
            // window — impossible on a real desktop. Report a screen that contains the window (never below 1920x1080).
            // `width`/`height` 0 leave the viewport alone; only the reported screen changes.
            let (ww, wh) = self.inner.config.window_size.unwrap_or((0, 0));
            self.override_on(
                tab,
                "Emulation.setDeviceMetricsOverride",
                json!({"width": 0, "height": 0, "deviceScaleFactor": 0, "mobile": false,
                       "screenWidth": ww.max(1920), "screenHeight": wh.max(1080)}),
            )
            .await?;
        }
        if let Some(g) = geo {
            self.override_on(
                tab,
                "Emulation.setTimezoneOverride",
                json!({"timezoneId": g.timezone}),
            )
            .await?;
            if let Some(l) = locale {
                self.override_on(tab, "Emulation.setLocaleOverride", json!({"locale": l}))
                    .await?;
            }
            if self.inner.permissions_granted.load(Ordering::SeqCst) {
                self.apply_geolocation(tab).await?;
            }
        }
        if let Some(script) = self.inner.config.webrtc.disable_script() {
            tab.send("Page.enable", json!({})).await?;
            tab.send(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": iife(script)}),
            )
            .await?;
        }
        if c.block_images_and_css {
            tab.block_images_and_css().await?;
        }
        if c.block_images {
            tab.block_images().await?;
        }
        self.install_auto_attach(tab).await
    }

    /// Send an emulation/UA override to `tab` and remember it for child targets.
    async fn override_on(&self, tab: &Tab, method: &str, params: Value) -> Result<()> {
        tab.send(method, params.clone()).await?;
        let mut g = self.inner.child_overrides.lock().unwrap();
        g.retain(|(m, _)| m != method);
        g.push((method.to_string(), params));
        Ok(())
    }

    /// Cross-site iframes (where Turnstile runs) and workers are separate CDP targets: the page's own overrides never
    /// reach them, so a headless Chrome would show `HeadlessChrome/…` and an 800 px screen *inside the widget*.
    /// Auto-attach to every child target (flat sessions), apply the same overrides before it executes anything, and
    /// resume it. Python's botasaurus does not do this.
    async fn install_auto_attach(&self, tab: &Tab) -> Result<()> {
        let conn = tab.connection().clone();
        let overrides = self.inner.child_overrides.clone();
        let mut own = conn.subscribe("Target");
        let mut nested = conn.subscribe(gc_cdp::SESSION_BUS);
        let params = json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true});
        let (c2, p2) = (conn.clone(), params.clone());
        tokio::spawn(async move {
            loop {
                let ev = tokio::select! { r = own.recv() => r, r = nested.recv() => r };
                match ev {
                    Ok(ev) if ev.method == "Target.attachedToTarget" => {
                        let (conn, overrides, params) = (c2.clone(), overrides.clone(), p2.clone());
                        tokio::spawn(async move {
                            let Some(sid) = ev.params["sessionId"].as_str() else {
                                return;
                            };
                            let cmds = overrides.lock().unwrap().clone();
                            for (m, p) in cmds {
                                let _ = conn.send_in_session(sid, &m, p).await; // not every command exists on every target type
                            }
                            let _ = conn
                                .send_in_session(sid, "Target.setAutoAttach", params)
                                .await; // grandchildren
                            if ev.params["waitingForDebugger"].as_bool().unwrap_or(false) {
                                let _ = conn
                                    .send_in_session(
                                        sid,
                                        "Runtime.runIfWaitingForDebugger",
                                        json!({}),
                                    )
                                    .await;
                            }
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });
        conn.send("Target.setAutoAttach", params).await.map(|_| ())
    }

    async fn apply_geolocation(&self, tab: &Tab) -> Result<()> {
        if let Some(g) = &self.inner.geo {
            self.override_on(
                tab,
                "Emulation.setGeolocationOverride",
                json!({"latitude": g.latitude, "longitude": g.longitude, "accuracy": 100}),
            )
            .await?;
        }
        Ok(())
    }

    // ---------- navigation ----------

    pub(crate) async fn after_navigation(&self, tab: &Tab, o: &GetOptions) -> Result<()> {
        if let Some(w) = o.wait {
            sleep_for_n_seconds(w).await;
        }
        tab.wait_till_document_is_ready(
            self.inner.config.cfg.wait_for_complete_page_load,
            o.timeout,
        )
        .await?;
        let mode = o
            .bypass_cloudflare
            .clone()
            .unwrap_or_else(|| self.inner.config.cfg.cloudflare.clone());
        if mode != CloudflareMode::Off {
            self.detect_and_bypass_cloudflare_with(mode).await?;
        }
        self.reading_pause().await;
        Ok(())
    }

    async fn navigate(&self, link: &str, referrer: Option<&str>) -> Result<Tab> {
        let tab = self.tab();
        let mut p = json!({"url": link});
        if let Some(r) = referrer {
            p["referrer"] = json!(r);
        }
        let r = tab.send("Page.navigate", p).await?;
        if let Some(err) = r["errorText"].as_str() {
            // Python ignores it (the error page still reaches readyState complete).
            tracing::debug!("navigation to {link} reported: {err}");
        }
        Ok(tab)
    }

    /// Python: `Driver.get(link, bypass_cloudflare, js_to_run_before_new_document, wait, timeout)`.
    pub async fn get(&self, link: &str) -> Result<Tab> {
        self.get_with(link, GetOptions::default()).await
    }

    /// Like [`Driver::get`] with the keyword arguments.
    pub async fn get_with(&self, link: &str, o: GetOptions) -> Result<Tab> {
        self.run_on_new_document(o.js_to_run_before_new_document.as_deref())
            .await?;
        let tab = self.navigate(link, None).await?;
        self.after_navigation(&tab, &o).await?;
        Ok(tab)
    }

    /// Python: `Driver.get_via(link, referer, ...)` — navigates with a `Referer`.
    pub async fn get_via(&self, link: &str, referer: &str, o: GetOptions) -> Result<Tab> {
        self.run_on_new_document(o.js_to_run_before_new_document.as_deref())
            .await?;
        let referer = format!("{}/", referer.trim_end_matches('/'));
        let tab = self.navigate(link, Some(&referer)).await?;
        self.after_navigation(&tab, &o).await?;
        Ok(tab)
    }

    /// Python: `Driver.open_link_in_new_tab(link, ...)` — the new tab becomes current.
    pub async fn open_link_in_new_tab(&self, link: &str, o: GetOptions) -> Result<Tab> {
        self.run_on_new_document(o.js_to_run_before_new_document.as_deref())
            .await?;
        let r = self
            .inner
            .browser
            .connection
            .send(
                "Target.createTarget",
                json!({"url": link, "newWindow": false}),
            )
            .await?;
        let id = r["targetId"]
            .as_str()
            .ok_or_else(|| Error::Driver("Target.createTarget returned no targetId".into()))?
            .to_string();
        let ws = Self::page_targets(&self.inner.config)
            .await?
            .into_iter()
            .find(|(i, _)| *i == id)
            .map(|(_, w)| w)
            .unwrap_or_else(|| {
                format!(
                    "ws://{}:{}/devtools/page/{id}",
                    self.inner.config.host, self.inner.config.port
                )
            });
        let tab =
            Tab::new(Connection::connect(&ws).await?, id).with_human(self.inner.human.clone());
        self.fix_tab(&tab).await?;
        self.set_current_tab(tab.clone());
        self.after_navigation(&tab, &o).await?;
        Ok(tab)
    }

    /// Python: `Driver.switch_to_tab(tab)`.
    pub fn switch_to_tab(&self, tab: Tab) {
        self.set_current_tab(tab);
    }

    /// Open page targets (attaches a connection to each). Python tracks these through
    /// `Target.setDiscoverTargets`; we query on demand so no extra domain is kept busy.
    pub async fn tabs(&self) -> Result<Vec<Tab>> {
        let mut out = Vec::new();
        for (id, ws) in Self::page_targets(&self.inner.config).await? {
            out.push(
                Tab::new(Connection::connect(&ws).await?, id).with_human(self.inner.human.clone()),
            );
        }
        Ok(out)
    }

    /// Python: `Driver.reload(js_to_run_before_new_document=None)`.
    pub async fn reload(&self, js_to_run_before_new_document: Option<&str>) -> Result<Tab> {
        let tab = self.tab();
        let mut p = json!({"ignoreCache": false});
        if let Some(js) = js_to_run_before_new_document {
            p["scriptToEvaluateOnLoad"] = json!(iife(js));
        }
        tab.send("Page.reload", p).await?;
        tab.wait_till_document_is_ready(self.inner.config.cfg.wait_for_complete_page_load, 60.0)
            .await?;
        Ok(tab)
    }

    /// Python: `Driver.run_on_new_document(script)`.
    pub async fn run_on_new_document(&self, script: Option<&str>) -> Result<()> {
        if let Some(s) = script.filter(|s| !s.is_empty()) {
            let tab = self.tab();
            tab.send("Page.enable", json!({})).await?;
            tab.send(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": iife(s)}),
            )
            .await?;
        }
        Ok(())
    }

    /// Python: `Driver.run_cdp_command(command)` — `command` is a method name plus params.
    pub async fn run_cdp_command(&self, method: &str, params: Value) -> Result<Value> {
        self.tab().send(method, params).await
    }

    // ---------- page info ----------

    /// Python: `Driver.run_js(script, args=None)` — `script` is a function body (use `return`).
    pub async fn run_js(&self, script: &str, args: Option<&Value>) -> Result<Value> {
        self.tab().evaluate(script, args).await
    }

    /// Python: `Driver.current_url`
    pub async fn current_url(&self) -> Result<String> {
        Ok(self
            .run_js("return window.location.href", None)
            .await?
            .as_str()
            .unwrap_or("")
            .to_string())
    }

    /// Python: `Driver.title` (`get_title_safe`: retries when the `<title>` element detaches).
    pub async fn title(&self) -> Result<String> {
        loop {
            let r: Result<String> = async {
                match self.select("title", None).await? {
                    Some(el) => el.text().await,
                    None => Ok(self
                        .run_js("return document.title", None)
                        .await?
                        .as_str()
                        .unwrap_or("")
                        .to_string()),
                }
            }
            .await;
            match r {
                Err(Error::DetachedElement) => println!("Title element is detached, Regetting"),
                other => return other,
            }
        }
    }

    /// Python: `Driver.page_html`
    pub async fn page_html(&self) -> Result<String> {
        self.tab().content().await
    }

    /// Python: `Driver.page_text`
    pub async fn page_text(&self) -> Result<String> {
        self.wait_for_element("body", Some(Wait::SHORT))
            .await?
            .text()
            .await
    }

    /// Python: `Driver.user_agent`
    pub async fn user_agent(&self) -> Result<String> {
        Ok(self
            .run_js("return navigator.userAgent", None)
            .await?
            .as_str()
            .unwrap_or("")
            .to_string())
    }

    // ---------- selection ----------

    /// Python: `Driver.select(selector, wait=Wait.SHORT)` — `None` if not found.
    pub async fn select(&self, selector: &str, wait: Option<f64>) -> Result<Option<Element>> {
        self.tab().select(selector, wait).await
    }

    /// Python: `Driver.select_all(selector, wait=Wait.SHORT)`
    pub async fn select_all(&self, selector: &str, wait: Option<f64>) -> Result<Vec<Element>> {
        self.tab().select_all(selector, wait).await
    }

    /// Python: `Driver.count(selector, wait=Wait.SHORT)`
    pub async fn count(&self, selector: &str, wait: Option<f64>) -> Result<usize> {
        self.tab().count(selector, wait).await
    }

    /// Python: `Driver.is_element_present(selector, wait=None)`
    pub async fn is_element_present(&self, selector: &str, wait: Option<f64>) -> Result<bool> {
        Ok(self.select(selector, wait).await?.is_some())
    }

    /// Python: `Driver.wait_for_element(selector, wait=Wait.SHORT)` — `ElementWithSelectorNotFoundException` on timeout.
    pub async fn wait_for_element(&self, selector: &str, wait: Option<f64>) -> Result<Element> {
        self.tab().wait_for(selector, wait).await
    }

    // ---------- interaction / extraction ----------

    /// Python: `Driver.click(selector, wait=Wait.SHORT)`
    pub async fn click(&self, selector: &str, wait: Option<f64>) -> Result<()> {
        self.wait_for_element(selector, wait).await?.click().await
    }

    /// Python: `Driver.type(selector, text, wait=Wait.SHORT)`
    pub async fn type_text(&self, selector: &str, text: &str, wait: Option<f64>) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .type_text(text)
            .await
    }

    /// Python: `Driver.get_text(selector, wait=Wait.SHORT)`
    pub async fn get_text(&self, selector: &str, wait: Option<f64>) -> Result<String> {
        self.wait_for_element(selector, wait).await?.text().await
    }

    /// Python: `Driver.get_attribute(selector, attribute, wait=Wait.SHORT)`
    pub async fn get_attribute(
        &self,
        selector: &str,
        attribute: &str,
        wait: Option<f64>,
    ) -> Result<Option<String>> {
        self.wait_for_element(selector, wait)
            .await?
            .get_attribute(attribute)
            .await
    }

    /// Python: `Driver.remove(selector, wait=Wait.SHORT)`
    pub async fn remove(&self, selector: &str, wait: Option<f64>) -> Result<()> {
        self.wait_for_element(selector, wait).await?.remove().await
    }

    // ---------- cookies ----------

    /// Python: `Driver.get_cookies()` — raw CDP cookie objects.
    pub async fn get_cookies(&self) -> Result<Vec<Value>> {
        let r = self.tab().send("Storage.getCookies", json!({})).await?;
        Ok(r["cookies"].as_array().cloned().unwrap_or_default())
    }

    /// Python: `Driver.get_cookies_dict()` — `{name: value}`.
    pub async fn get_cookies_dict(&self) -> Result<serde_json::Map<String, Value>> {
        Ok(self
            .get_cookies()
            .await?
            .into_iter()
            .filter_map(|c| Some((c["name"].as_str()?.to_string(), c["value"].clone())))
            .collect())
    }

    /// Python: `Driver.add_cookies(cookies)`
    pub async fn add_cookies(&self, cookies: &[Value]) -> Result<()> {
        self.tab()
            .send("Storage.setCookies", json!({"cookies": cookies}))
            .await
            .map(|_| ())
    }

    /// Python: `Driver.delete_cookies()`
    pub async fn delete_cookies(&self) -> Result<()> {
        self.tab()
            .send("Storage.clearCookies", json!({}))
            .await
            .map(|_| ())
    }

    // tiny_profile: cookies saved to / loaded from `profiles/<profile>/profile.json`.
    fn tiny_profile_path(&self) -> Option<String> {
        self.inner
            .config
            .cfg
            .profile
            .as_ref()
            .map(|p| format!("profiles/{p}/profile.json"))
    }

    async fn load_tiny_profile(&self) -> Result<()> {
        let Some(path) = self.tiny_profile_path() else {
            return Ok(());
        };
        if let Some(dir) = std::path::Path::new(&path).parent() {
            std::fs::create_dir_all(dir)?;
        }
        if !std::path::Path::new(&path).is_file() {
            return Ok(());
        }
        if let Value::Array(c) = bt::read_json(&path)? {
            self.add_cookies(&c).await?;
        }
        Ok(())
    }

    async fn save_tiny_profile(&self) -> Result<()> {
        let Some(path) = self.tiny_profile_path() else {
            return Ok(());
        };
        let cookies = Value::Array(self.get_cookies().await?);
        bt::write_json(&cookies, &path, false)?;
        Ok(())
    }

    // ---------- files / media ----------

    /// Export this browser session's clearance (CLAUDE.md §4.3.3): the cookies that apply to the current page,
    /// the exact user agent, the proxy (with credentials) and the origin. Feed it to
    /// `gc_request::Request::with_clearance` to replay the session over fast HTTP. The cookies only work while
    /// the IP, user agent and TLS fingerprint stay the same.
    pub async fn export_clearance(&self) -> Result<gc_utils::Clearance> {
        let origin = self
            .run_js("return location.origin", None)
            .await?
            .as_str()
            .unwrap_or("")
            .to_string();
        if origin.is_empty() || origin == "null" {
            return Err(Error::Driver(
                "export_clearance needs a loaded http(s) page (current origin is empty)".into(),
            ));
        }
        let host = url_host(&origin);
        let cookies = self
            .get_cookies()
            .await?
            .into_iter()
            .filter_map(|c| {
                let cookie = gc_utils::ClearanceCookie {
                    name: c["name"].as_str()?.to_string(),
                    value: c["value"].as_str()?.to_string(),
                    domain: c["domain"].as_str()?.to_string(),
                    path: c["path"].as_str().unwrap_or("/").to_string(),
                    secure: c["secure"].as_bool().unwrap_or(false),
                };
                // keep what a request to this origin would send (any path: the caller picks URLs later)
                let applies =
                    gc_utils::Clearance::cookie_applies(&cookie, &host, &cookie.path, true);
                applies.then_some(cookie)
            })
            .collect();
        Ok(gc_utils::Clearance {
            cookies,
            user_agent: self.user_agent().await?,
            proxy: self.inner.proxy_url.clone(),
            origin,
        })
    }

    /// Python: `Driver.save_screenshot(filename)` — `None` uses a timestamped name.
    pub async fn save_screenshot(&self, filename: Option<&str>) -> Result<String> {
        self.tab().save_screenshot(filename).await
    }

    // ---------- misc ----------

    /// Python: `Driver.sleep(n)`
    pub async fn sleep(&self, n: f64) {
        self.sleep_idle(n).await;
    }

    /// Python: `Driver.short_random_sleep()` — `U(2, 4)` rounded to 2 decimals.
    pub async fn short_random_sleep(&self) {
        use rand::Rng;
        let n = (rand::rng().random_range(2.0..4.0_f64) * 100.0).round() / 100.0;
        self.sleep_idle(n).await;
    }

    /// Python: `Driver.long_random_sleep()` — `U(6, 9)` rounded to 2 decimals.
    pub async fn long_random_sleep(&self) {
        use rand::Rng;
        let n = (rand::rng().random_range(6.0..9.0_f64) * 100.0).round() / 100.0;
        self.sleep_idle(n).await;
    }

    /// Python: `Driver.block_urls(urls)`
    pub async fn block_urls(&self, urls: &[&str]) -> Result<()> {
        self.tab().block_urls(urls).await
    }

    /// Python: `Driver.block_images()`
    pub async fn block_images(&self) -> Result<()> {
        self.tab().block_images().await
    }

    /// Python: `Driver.block_images_and_css()`
    pub async fn block_images_and_css(&self) -> Result<()> {
        self.tab().block_images_and_css().await
    }

    /// Python: `Driver.grant_all_permissions()`
    pub async fn grant_all_permissions(&self) -> Result<()> {
        let perms = [
            "audioCapture",
            "backgroundSync",
            "backgroundFetch",
            "clipboardReadWrite",
            "clipboardSanitizedWrite",
            "displayCapture",
            "durableStorage",
            "geolocation",
            "idleDetection",
            "localFonts",
            "midi",
            "midiSysex",
            "nfc",
            "notifications",
            "paymentHandler",
            "periodicBackgroundSync",
            "protectedMediaIdentifier",
            "sensors",
            "storageAccess",
            "topLevelStorageAccess",
            "videoCapture",
            "wakeLockScreen",
            "wakeLockSystem",
            "windowManagement",
        ];
        let conn = &self.inner.browser.connection;
        // `Browser.grantPermissions` means "grant THESE and reject all others" and fails as a whole when one
        // type cannot be granted on this platform (e.g. `protectedMediaIdentifier` on Linux). So: try the full
        // list; if Chrome refuses, probe each name to learn which are unsupported, then grant the supported
        // set in a single call. Errors other than "can't be granted" still surface.
        if conn
            .send("Browser.grantPermissions", json!({"permissions": perms}))
            .await
            .is_err()
        {
            let mut supported = Vec::new();
            for p in perms {
                match conn
                    .send("Browser.grantPermissions", json!({"permissions": [p]}))
                    .await
                {
                    Ok(_) => supported.push(p),
                    Err(Error::Chrome { message, .. }) if message.contains("can't be granted") => {
                        tracing::debug!("permission {p} cannot be granted on this platform");
                    }
                    Err(e) => return Err(e),
                }
            }
            conn.send(
                "Browser.grantPermissions",
                json!({"permissions": supported}),
            )
            .await?;
        }
        // geo-sync: once location permission is granted, report the proxy's coordinates.
        self.inner.permissions_granted.store(true, Ordering::SeqCst);
        self.apply_geolocation(&self.tab()).await
    }

    /// Python: `Driver.allow_insecure_connections()` — types `thisisunsafe` on the warning page.
    pub async fn allow_insecure_connections(&self) -> Result<()> {
        self.wait_for_element("body", Some(Wait::SHORT))
            .await?
            .type_text("thisisunsafe")
            .await
    }

    /// Python: `Driver.prompt(text)` — print `text`, beep if `beep` is set, wait for Enter.
    /// Blocking stdin read runs off the async threads; returns `None` on closed stdin.
    pub async fn prompt(&self, text: &str) -> Option<String> {
        let (text, beep) = (text.to_string(), self.inner.config.cfg.beep);
        tokio::task::spawn_blocking(move || gc_utils::prompt::beep_input(&text, beep))
            .await
            .ok()
            .flatten()
    }

    /// Python: `Driver.open_in_devtools()` — open the DevTools inspector page for the current tab in the
    /// system browser (handy to debug headless runs). Best effort: failure to launch a browser is ignored.
    pub fn open_in_devtools(&self) {
        let c = &self.inner.config;
        let url = format!(
            "http://{h}:{p}/devtools/inspector.html?ws={h}:{p}/devtools/page/{id}",
            h = c.host,
            p = c.port,
            id = self.tab().target_id()
        );
        let (prog, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
            ("open", vec![&url])
        } else if cfg!(windows) {
            ("cmd", vec!["/C", "start", "", &url])
        } else {
            ("xdg-open", vec![&url])
        };
        let _ = std::process::Command::new(prog)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    /// Python: `Driver.close()` — saves tiny-profile cookies, closes Chrome, kills the process tree and
    /// deletes the temporary profile. Safe to call twice.
    pub async fn close(&self) {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.inner.config.cfg.tiny_profile {
            if let Err(e) = self.save_tiny_profile().await {
                eprintln!("Failed to save tiny profile cookies: {e}");
            }
        }
        self.inner.browser.close().await;
        if let Some(lp) = &self.inner.local_proxy {
            lp.close();
        }
    }
}
