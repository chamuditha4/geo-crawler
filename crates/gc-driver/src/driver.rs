//! Python: `Driver` in `botasaurus_driver/driver.py` (Phase 2 subset: launch, navigation, selectors,
//! click/type, text/attributes, JS, cookies, screenshots, close).

use crate::config::{DriverConfig, ResolvedConfig};
use crate::element::Element;
use crate::http;
use crate::launch::Browser;
use crate::tab::Tab;
use gc_cdp::Connection;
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
    /// Python: `bypass_cloudflare`. `true` returns `Error::Unimplemented` until Phase 6c.
    pub bypass_cloudflare: bool,
    pub js_to_run_before_new_document: Option<String>,
    /// Seconds to sleep after navigation (prints `Sleeping for n seconds...`).
    pub wait: Option<f64>,
    pub timeout: f64,
}

impl Default for GetOptions {
    fn default() -> Self {
        Self {
            bypass_cloudflare: false,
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
}

/// A running Chrome you can drive. Cheap to clone (shared handle).
#[derive(Clone)]
pub struct Driver {
    inner: Arc<Inner>,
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
    pub async fn new(config: DriverConfig) -> Result<Driver> {
        let config = Arc::new(config.resolve()?);
        let browser = Browser::launch(config.clone()).await?;
        let tab = match Self::first_tab(&config).await {
            Ok(t) => t,
            Err(e) => {
                browser.close().await;
                return Err(e);
            }
        };
        let d = Driver {
            inner: Arc::new(Inner {
                config: config.clone(),
                browser,
                tab: RwLock::new(tab.clone()),
                closed: AtomicBool::new(false),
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
        Ok(d)
    }

    /// The resolved configuration (incl. `retry` state: `is_retry`, `retry_attempt`, `is_last_retry`).
    pub fn config(&self) -> &ResolvedConfig {
        &self.inner.config
    }

    /// The browser (pid, browser-level CDP connection).
    pub fn browser(&self) -> &Browser {
        &self.inner.browser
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
        if c.headless {
            let ua = tab.evaluate("return navigator.userAgent", None).await?;
            if let Some(ua) = ua.as_str() {
                tab.connection().send_nowait(
                    "Network.setUserAgentOverride",
                    json!({"userAgent": ua.replace("Headless", "")}),
                )?;
            }
        }
        if c.block_images_and_css {
            tab.block_images_and_css().await?;
        }
        if c.block_images {
            tab.block_images().await?;
        }
        Ok(())
    }

    // ---------- navigation ----------

    async fn after_navigation(&self, tab: &Tab, o: &GetOptions) -> Result<()> {
        if let Some(w) = o.wait {
            sleep_for_n_seconds(w).await;
        }
        tab.wait_till_document_is_ready(
            self.inner.config.cfg.wait_for_complete_page_load,
            o.timeout,
        )
        .await?;
        if o.bypass_cloudflare {
            return Err(Error::Unimplemented("bypass_cloudflare (Phase 6c)".into()));
        }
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
        let tab = Tab::new(Connection::connect(&ws).await?, id);
        self.fix_tab(&tab).await?;
        *self.inner.tab.write().unwrap() = tab.clone();
        self.after_navigation(&tab, &o).await?;
        Ok(tab)
    }

    /// Python: `Driver.switch_to_tab(tab)`.
    pub fn switch_to_tab(&self, tab: Tab) {
        *self.inner.tab.write().unwrap() = tab;
    }

    /// Open page targets (attaches a connection to each). Python tracks these through
    /// `Target.setDiscoverTargets`; we query on demand so no extra domain is kept busy.
    pub async fn tabs(&self) -> Result<Vec<Tab>> {
        let mut out = Vec::new();
        for (id, ws) in Self::page_targets(&self.inner.config).await? {
            out.push(Tab::new(Connection::connect(&ws).await?, id));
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

    /// Python: `Driver.save_screenshot(filename)` — `None` uses a timestamped name.
    pub async fn save_screenshot(&self, filename: Option<&str>) -> Result<String> {
        self.tab().save_screenshot(filename).await
    }

    // ---------- misc ----------

    /// Python: `Driver.sleep(n)`
    pub async fn sleep(&self, n: f64) {
        sleep_for_n_seconds(n).await;
    }

    /// Python: `Driver.short_random_sleep()` — `U(2, 4)` rounded to 2 decimals.
    pub async fn short_random_sleep(&self) {
        use rand::Rng;
        let n = (rand::rng().random_range(2.0..4.0_f64) * 100.0).round() / 100.0;
        sleep_for_n_seconds(n).await;
    }

    /// Python: `Driver.long_random_sleep()` — `U(6, 9)` rounded to 2 decimals.
    pub async fn long_random_sleep(&self) {
        use rand::Rng;
        let n = (rand::rng().random_range(6.0..9.0_f64) * 100.0).round() / 100.0;
        sleep_for_n_seconds(n).await;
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
        self.inner
            .browser
            .connection
            .send("Browser.grantPermissions", json!({"permissions": perms}))
            .await
            .map(|_| ())
    }

    /// Python: `Driver.allow_insecure_connections()` — types `thisisunsafe` on the warning page.
    pub async fn allow_insecure_connections(&self) -> Result<()> {
        self.wait_for_element("body", Some(Wait::SHORT))
            .await?
            .type_text("thisisunsafe")
            .await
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
    }
}
