//! The rest of the `Driver` API (Phase 6a): text and label finders, forms, links, scrolling, uploads, iframes,
//! shadow roots, page-state waits, `google_get`, interception, storage, profiles and downloads.
//! Python: `driver.py` (`BrowserTab`) and `driver_utils.py`.

use crate::driver::{Driver, GetOptions};
use crate::element::{Element, SelectBy};
use crate::interception::{self, DriverResponse, Responses};
use crate::page_requests::PageRequests;
use crate::paths;
use crate::profile::{Profile, Profiles};
use crate::storage::PageLocalStorage;
use gc_utils::{Error, Result};
use rand::Rng;
use serde_json::{json, Map, Value};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn input_for_selector(kind: &str, for_attr: &str) -> String {
    let id = format!("[id={}]", css_str(for_attr));
    match kind {
        "text" => format!("input{id}, textarea{id}"),
        "checkbox" => format!("input{id}"),
        _ => format!("input{id}, textarea{id}, select{id}"),
    }
}

fn css_str(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn inside_input_selector(kind: &str) -> &'static str {
    match kind {
        "text" => "input,textarea",
        "checkbox" => "input",
        _ => "input,textarea,select",
    }
}

fn random_string(len: usize) -> String {
    let mut rng = rand::rng();
    (0..len)
        .map(|_| {
            let c = rng.random_range(0..52u8);
            (if c < 26 { b'a' + c } else { b'A' + c - 26 }) as char
        })
        .collect()
}

impl Driver {
    // ------------------------------------------------------------------ text finders

    /// Python: `Driver.get_element_containing_text(text, wait=Wait.SHORT, type=None)`.
    pub async fn get_element_containing_text(
        &self,
        text: &str,
        wait: Option<f64>,
        type_: Option<&str>,
    ) -> Result<Option<Element>> {
        self.tab()
            .scope()
            .get_element_containing_text(text, wait, type_, false)
            .await
    }

    /// Python: `Driver.get_all_elements_containing_text`.
    pub async fn get_all_elements_containing_text(
        &self,
        text: &str,
        wait: Option<f64>,
        type_: Option<&str>,
    ) -> Result<Vec<Element>> {
        self.tab()
            .scope()
            .get_all_elements_containing_text(text, wait, type_, false)
            .await
    }

    /// Python: `Driver.get_element_with_exact_text`.
    pub async fn get_element_with_exact_text(
        &self,
        text: &str,
        wait: Option<f64>,
        type_: Option<&str>,
    ) -> Result<Option<Element>> {
        self.tab()
            .scope()
            .get_element_containing_text(text, wait, type_, true)
            .await
    }

    /// Python: `Driver.get_all_elements_with_exact_text`.
    pub async fn get_all_elements_with_exact_text(
        &self,
        text: &str,
        wait: Option<f64>,
        type_: Option<&str>,
    ) -> Result<Vec<Element>> {
        self.tab()
            .scope()
            .get_all_elements_containing_text(text, wait, type_, true)
            .await
    }

    /// Python: `Driver.click_element_containing_text(text, wait)` — `ElementWithTextNotFoundException` if absent.
    pub async fn click_element_containing_text(&self, text: &str, wait: Option<f64>) -> Result<()> {
        self.get_element_containing_text(text, wait, None)
            .await?
            .ok_or_else(|| Error::ElementWithTextNotFound(text.to_string()))?
            .click()
            .await
    }

    // ------------------------------------------------------------------ labels

    /// Python: `get_input_el(driver, label, wait, type)` — `kind` is `"text"`, `"checkbox"` or `"any"`.
    async fn input_for_label(
        &self,
        label: &str,
        wait: Option<f64>,
        kind: &str,
    ) -> Result<Option<Element>> {
        let els = self
            .get_all_elements_containing_text(label, wait, None)
            .await?;
        // Prioritise <label> elements.
        for el in els.iter().filter(|e| e.tag_name() == "label") {
            let found = match el
                .attributes_map()
                .get("for")
                .and_then(Value::as_str)
                .filter(|f| !f.is_empty())
            {
                Some(f) => self.select(&input_for_selector(kind, f), None).await?,
                None => el.select(inside_input_selector(kind), None).await?,
            };
            if found.is_some() {
                return Ok(found);
            }
        }
        for el in els.iter().filter(|e| e.tag_name() != "label") {
            if let Some(l) = el.get_parent_which_is("label").await? {
                let found = match l
                    .attributes_map()
                    .get("for")
                    .and_then(Value::as_str)
                    .filter(|f| !f.is_empty())
                {
                    Some(f) => self.select(&input_for_selector(kind, f), None).await?,
                    None => l.select(inside_input_selector(kind), None).await?,
                };
                if found.is_some() {
                    return Ok(found);
                }
            }
        }
        Ok(None)
    }

    /// Python: `Driver.type_by_label(label, text, wait)`.
    pub async fn type_by_label(&self, label: &str, text: &str, wait: Option<f64>) -> Result<()> {
        self.input_for_label(label, wait, "text")
            .await?
            .ok_or_else(|| Error::InputElementForLabelNotFound(label.to_string()))?
            .type_text(text)
            .await
    }

    /// Python: `Driver.get_input_by_label(label, wait)`.
    pub async fn get_input_by_label(&self, label: &str, wait: Option<f64>) -> Result<Element> {
        self.input_for_label(label, wait, "any")
            .await?
            .ok_or_else(|| Error::InputElementForLabelNotFound(label.to_string()))
    }

    /// Python: `Driver.check_element_by_label(label, wait)`.
    pub async fn check_element_by_label(&self, label: &str, wait: Option<f64>) -> Result<()> {
        self.input_for_label(label, wait, "checkbox")
            .await?
            .ok_or_else(|| Error::CheckboxElementForLabelNotFound(label.to_string()))?
            .check_element()
            .await
    }

    /// Python: `Driver.uncheck_element_by_label(label, wait)`.
    pub async fn uncheck_element_by_label(&self, label: &str, wait: Option<f64>) -> Result<()> {
        self.input_for_label(label, wait, "checkbox")
            .await?
            .ok_or_else(|| Error::CheckboxElementForLabelNotFound(label.to_string()))?
            .uncheck_element()
            .await
    }

    // ------------------------------------------------------------------ forms

    /// Python: `Driver.clear(selector, wait)`.
    pub async fn clear(&self, selector: &str, wait: Option<f64>) -> Result<()> {
        self.wait_for_element(selector, wait).await?.clear().await
    }
    /// Python: `Driver.focus(selector, wait)`.
    pub async fn focus(&self, selector: &str, wait: Option<f64>) -> Result<()> {
        self.wait_for_element(selector, wait).await?.focus().await
    }
    /// Python: `Driver.set_value(selector, value, wait)`.
    pub async fn set_value(&self, selector: &str, value: &str, wait: Option<f64>) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .set_value(value)
            .await
    }
    /// Python: `Driver.set_text(selector, text, wait)`.
    pub async fn set_text(&self, selector: &str, text: &str, wait: Option<f64>) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .set_text(text)
            .await
    }
    /// Python: `Driver.check_element(selector, wait)`.
    pub async fn check_element(&self, selector: &str, wait: Option<f64>) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .check_element()
            .await
    }
    /// Python: `Driver.uncheck_element(selector, wait)`.
    pub async fn uncheck_element(&self, selector: &str, wait: Option<f64>) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .uncheck_element()
            .await
    }
    /// Python: `Driver.select_option(selector, value=, index=, label=, wait)`.
    pub async fn select_option(
        &self,
        selector: &str,
        by: &SelectBy,
        wait: Option<f64>,
    ) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .select_option(by, wait)
            .await
    }

    // ------------------------------------------------------------------ links & attributes

    /// Python: `Driver.get_all_attributes(selector, wait)`.
    pub async fn get_all_attributes(
        &self,
        selector: &str,
        wait: Option<f64>,
    ) -> Result<Map<String, Value>> {
        Ok(self
            .wait_for_element(selector, wait)
            .await?
            .attributes_map())
    }

    /// Python: `Driver.get_link(selector, url_contains_text, element_contains_text, wait)`.
    pub async fn get_link(
        &self,
        selector: &str,
        url_contains: Option<&str>,
        text_contains: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Option<String>> {
        let els = self
            .tab()
            .scope()
            .select_all_named(selector, Some("a"), wait)
            .await?;
        crate::scope::first_link(els, url_contains, text_contains, Element::href).await
    }

    /// Python: `Driver.get_all_links(selector=None, ...)` (default `a[href]`).
    pub async fn get_all_links(
        &self,
        selector: Option<&str>,
        url_contains: Option<&str>,
        text_contains: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Vec<String>> {
        let els = self
            .tab()
            .scope()
            .select_all_named(
                selector.filter(|s| !s.is_empty()).unwrap_or("a[href]"),
                Some("a"),
                wait,
            )
            .await?;
        crate::scope::all_links(els, url_contains, text_contains, Element::href).await
    }

    /// Python: `Driver.get_image_link(selector, ...)`.
    pub async fn get_image_link(
        &self,
        selector: &str,
        url_contains: Option<&str>,
        text_contains: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Option<String>> {
        let els = self
            .tab()
            .scope()
            .select_all_named(selector, Some("img"), wait)
            .await?;
        crate::scope::first_link(els, url_contains, text_contains, Element::src).await
    }

    /// Python: `Driver.get_all_image_links(selector=None, ...)` (default `img[src]`).
    pub async fn get_all_image_links(
        &self,
        selector: Option<&str>,
        url_contains: Option<&str>,
        text_contains: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Vec<String>> {
        let els = self
            .tab()
            .scope()
            .select_all_named(
                selector.filter(|s| !s.is_empty()).unwrap_or("img[src]"),
                Some("img"),
                wait,
            )
            .await?;
        crate::scope::all_links(els, url_contains, text_contains, Element::src).await
    }

    // ------------------------------------------------------------------ scrolling & files

    /// Python: `Driver.scroll_to_bottom(selector=None, smooth_scroll=True, wait)`.
    pub async fn scroll_to_bottom(
        &self,
        selector: Option<&str>,
        smooth: bool,
        wait: Option<f64>,
    ) -> Result<()> {
        match selector.filter(|s| !s.is_empty()) {
            Some(s) => {
                self.wait_for_element(s, wait)
                    .await?
                    .scroll_to_bottom(smooth)
                    .await
            }
            None => {
                let b = if smooth { "smooth" } else { "auto" };
                self.run_js(
                    "window.scrollTo({top: document.body.scrollHeight, behavior: args.b});",
                    Some(&json!({"b": b})),
                )
                .await
                .map(|_| ())
            }
        }
    }

    /// Python: `Driver.can_scroll_further(selector=None, wait)`.
    pub async fn can_scroll_further(
        &self,
        selector: Option<&str>,
        wait: Option<f64>,
    ) -> Result<bool> {
        match selector.filter(|s| !s.is_empty()) {
            Some(s) => self.wait_for_element(s, wait).await?.can_scroll_further().await,
            None => Ok(self
                .run_js("return !(Math.abs(document.body.scrollHeight - (window.innerHeight + window.scrollY)) <= 3)", None)
                .await?
                == Value::Bool(true)),
        }
    }

    /// Python: `Driver.scroll(selector=None, by=1000, smooth_scroll=True, wait)`.
    pub async fn scroll(
        &self,
        selector: Option<&str>,
        by: i64,
        smooth: bool,
        wait: Option<f64>,
    ) -> Result<()> {
        match selector.filter(|s| !s.is_empty()) {
            Some(s) => {
                self.wait_for_element(s, wait)
                    .await?
                    .scroll(by, smooth)
                    .await
            }
            None => {
                let b = if smooth { "smooth" } else { "auto" };
                self.run_js(
                    "window.scrollBy({top: args.by, behavior: args.b});",
                    Some(&json!({"by": by, "b": b})),
                )
                .await
                .map(|_| ())
            }
        }
    }

    /// Python: `Driver.scroll_into_view(selector, wait)`.
    pub async fn scroll_into_view(&self, selector: &str, wait: Option<f64>) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .scroll_into_view()
            .await
    }

    /// Python: `Driver.upload_file(selector, file_path, wait)`.
    pub async fn upload_file(
        &self,
        selector: &str,
        file_path: &str,
        wait: Option<f64>,
    ) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .upload_file(file_path)
            .await
    }

    /// Python: `Driver.upload_multiple_files(selector, file_paths, wait)`.
    pub async fn upload_multiple_files(
        &self,
        selector: &str,
        file_paths: &[&str],
        wait: Option<f64>,
    ) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .upload_multiple_files(file_paths)
            .await
    }

    // ------------------------------------------------------------------ iframes, shadow DOM, points

    /// Python: `Driver.select_iframe(selector, wait)` — the iframe element; select inside it with
    /// `.select(...)`. Nested and cross-origin iframes work (they are in-process under botasaurus's flags).
    pub async fn select_iframe(
        &self,
        selector: &str,
        wait: Option<f64>,
    ) -> Result<Option<Element>> {
        self.select(selector, wait).await
    }

    /// Python: `Driver.get_iframe_by_link(link_regex=None, wait)` — the first iframe whose document URL matches.
    pub async fn get_iframe_by_link(
        &self,
        link_regex: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Option<Element>> {
        crate::scope::iframe_by_link(&self.tab().scope(), link_regex, wait).await
    }

    /// Python: `Element.get_shadow_root` reached through a selector.
    pub async fn get_shadow_root(
        &self,
        selector: &str,
        wait: Option<f64>,
    ) -> Result<Option<Element>> {
        self.wait_for_element(selector, wait)
            .await?
            .get_shadow_root(wait)
            .await
    }

    async fn element_at_point_once(&self, x: f64, y: f64) -> Result<Option<Element>> {
        let tab = self.tab();
        let _ = tab.send("DOM.getDocument", json!({"depth": 0})).await?;
        let (cx, cy) = (x.ceil() as i64, y.ceil() as i64);
        for attempt in 0..2 {
            match tab
                .send(
                    "DOM.getNodeForLocation",
                    json!({"x": cx, "y": cy, "includeUserAgentShadowDOM": false}),
                )
                .await
            {
                Ok(r) => {
                    let Some(b) = r["backendNodeId"].as_i64() else {
                        return Ok(None);
                    };
                    let d = tab
                        .send("DOM.describeNode", json!({"backendNodeId": b}))
                        .await?;
                    return Ok(Some(Element::from_node(
                        tab.clone(),
                        &d["node"],
                        std::sync::Arc::new(Vec::new()),
                        None,
                    )));
                }
                // Python retries once after a second ("No node found" while layout settles).
                Err(Error::Chrome { message, .. })
                    if message.contains("No node found") && attempt == 0 =>
                {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    /// Python: `Driver.get_element_at_point(x, y, child_selector=None, wait)` (viewport coordinates).
    pub async fn get_element_at_point(
        &self,
        x: f64,
        y: f64,
        child_selector: Option<&str>,
        wait: Option<f64>,
    ) -> Result<Option<Element>> {
        let el = crate::scope::Scope::poll(wait, || self.element_at_point_once(x, y)).await?;
        let Some(el) = el else { return Ok(None) };
        let Some(sel) = child_selector.filter(|s| !s.is_empty()) else {
            return Ok(Some(el));
        };
        let mut found = el.select(sel, None).await?;
        if found.is_none() {
            if let Some(w) = wait.filter(|w| *w > 0.0) {
                let start = Instant::now();
                while found.is_none() {
                    if let Some(e) = self.element_at_point_once(x, y).await? {
                        found = e.select(sel, None).await?;
                    }
                    if start.elapsed().as_secs_f64() > w {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
        Ok(found)
    }

    // ------------------------------------------------------------------ page state

    /// Python: `Driver.wait_for_page_to_be(expected_url, wait=8, raise_exception=True)` — `expected` entries that
    /// start with `http(s)://` must equal the URL, others only need to be contained in it.
    pub async fn wait_for_page_to_be(
        &self,
        expected: &[&str],
        wait: Option<f64>,
        raise_exception: bool,
    ) -> Result<bool> {
        let check = |url: &str| {
            expected.iter().any(|e| {
                if e.starts_with("https://") || e.starts_with("http://") {
                    *e == url
                } else {
                    url.contains(e)
                }
            })
        };
        match wait {
            None => {
                if check(&self.current_url().await?) {
                    self.tab().wait_till_document_is_ready(true, 60.0).await?;
                    return Ok(true);
                }
                Ok(false)
            }
            Some(w) => {
                let mut t = 0.0;
                while t < w {
                    if check(&self.current_url().await?) {
                        self.tab().wait_till_document_is_ready(true, 60.0).await?;
                        return Ok(true);
                    }
                    t += 0.2;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                if raise_exception {
                    return Err(Error::PageNotFound {
                        target: expected.join(", "),
                        wait: Some(w),
                    });
                }
                Ok(false)
            }
        }
    }

    /// Python: `Driver.is_in_page(target)`.
    pub async fn is_in_page(&self, target: &str) -> Result<bool> {
        self.wait_for_page_to_be(&[target], None, false).await
    }

    /// Python: `Driver.get_via_this_page(link, ...)` — navigates by setting `window.location.href`, so the
    /// `Referer` is the current page.
    pub async fn get_via_this_page(&self, link: &str, o: GetOptions) -> Result<crate::tab::Tab> {
        self.run_on_new_document(o.js_to_run_before_new_document.as_deref())
            .await?;
        let current = self.current_url().await?;
        self.run_js(
            "window.location.href = args.link;",
            Some(&json!({"link": link})),
        )
        .await?;
        if current != link {
            let start = Instant::now();
            while self.current_url().await? == current {
                if start.elapsed().as_secs_f64() > o.timeout {
                    return Err(Error::Timeout(format!(
                        "Page did not navigate away from {current} within {} seconds",
                        o.timeout
                    )));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        let tab = self.tab();
        self.after_navigation(&tab, &o).await?;
        Ok(tab)
    }

    /// Python: `Driver.google_get(link, ..., accept_google_cookies=False)` — opens `link` with Google as the referrer.
    pub async fn google_get(
        &self,
        link: &str,
        accept_google_cookies: bool,
        o: GetOptions,
    ) -> Result<crate::tab::Tab> {
        if accept_google_cookies && !self.google_accepted().load(Ordering::SeqCst) {
            self.get_with(
                "https://www.google.com/",
                GetOptions {
                    js_to_run_before_new_document: o.js_to_run_before_new_document.clone(),
                    ..GetOptions::default()
                },
            )
            .await?;
            if self.current_url().await?.contains("/sorry/") {
                println!("Blocked by Google");
            } else {
                self.perform_accept_google_cookies().await?;
                self.google_accepted().store(true, Ordering::SeqCst);
            }
        }
        self.get_via(link, "https://www.google.com/", o).await
    }

    /// Python: `perform_accept_google_cookies_action` + `verify_cookies`.
    async fn perform_accept_google_cookies(&self) -> Result<()> {
        if self
            .select(r#"[role="combobox"], [role="search"]"#, Some(16.0))
            .await?
            .is_none()
        {
            return Err(Error::Driver("Failed to load google.com".into()));
        }
        if let Some(btn) = self.select("button#L2AGLb", None).await? {
            btn.click().await?;
            let start = Instant::now();
            loop {
                if self.get_cookies_dict().await?.contains_key("NID") {
                    return Ok(());
                }
                if start.elapsed().as_secs_f64() >= 8.0 {
                    return Err(Error::GoogleCookieConsent);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        Ok(())
    }

    /// Python: `Driver.sleep_forever()` — keeps the browser open for manual inspection (never returns).
    pub async fn sleep_forever(&self) -> Result<()> {
        println!("Sleeping Forever");
        loop {
            tokio::time::sleep(Duration::from_secs(100)).await;
        }
    }

    /// Python: `Driver.get_js_variable(variable_name)` — the variable's JSON-serialisable value.
    pub async fn get_js_variable(&self, variable_name: &str) -> Result<Value> {
        self.run_js(&format!("return ({variable_name})"), None)
            .await
    }

    // ------------------------------------------------------------------ interception

    /// Python: `Driver.prevent_fetch_spying()` — keeps a private copy of `window.fetch` that
    /// `driver.requests` uses, so page scripts that wrap `fetch` cannot see those requests.
    pub async fn prevent_fetch_spying(&self) -> Result<()> {
        let name = random_string(32);
        self.run_on_new_document(Some(&format!("window.{name} = window.fetch")))
            .await?;
        self.set_native_fetch(name);
        Ok(())
    }

    /// Python: `Driver.before_request_sent(handler)` — `handler(request_id, request, event)`.
    pub async fn before_request_sent<F>(&self, handler: F) -> Result<()>
    where
        F: Fn(&str, &Value, &Value) + Send + Sync + 'static,
    {
        interception::add_handler(&self.tab(), "Network.requestWillBeSent", "request", handler)
            .await
    }

    /// Python: `Driver.after_response_received(handler)` — `handler(request_id, response, event)`.
    pub async fn after_response_received<F>(&self, handler: F) -> Result<()>
    where
        F: Fn(&str, &Value, &Value) + Send + Sync + 'static,
    {
        interception::add_handler(&self.tab(), "Network.responseReceived", "response", handler)
            .await
    }

    /// Python: `Responses(driver)` — a collector bound to the current tab.
    pub fn responses(&self) -> Responses {
        Responses::new(self.tab())
    }

    /// Python: `Driver.collect_response(request_id)`.
    pub async fn collect_response(&self, request_id: &str) -> Result<DriverResponse> {
        interception::collect_response(&self.tab(), request_id).await
    }

    /// Python: `Driver.collect_responses(request_ids)`.
    pub async fn collect_responses(&self, request_ids: &[String]) -> Result<Vec<DriverResponse>> {
        let mut out = Vec::new();
        for id in request_ids {
            out.push(self.collect_response(id).await?);
        }
        Ok(out)
    }

    /// Python: `driver.requests` — `fetch()` inside the page.
    pub fn requests(&self) -> PageRequests {
        PageRequests {
            driver: self.clone(),
        }
    }

    // ------------------------------------------------------------------ storage & profile

    /// Python: `driver.local_storage`.
    pub fn local_storage(&self) -> PageLocalStorage {
        PageLocalStorage {
            driver: self.clone(),
        }
    }

    /// Python: `Driver.get_local_storage()`.
    pub async fn get_local_storage(&self) -> Result<Map<String, Value>> {
        self.local_storage().items().await
    }

    /// Python: `Driver.add_local_storage(dict)` (non-string values are stored as their JSON text).
    pub async fn add_local_storage(&self, items: &Map<String, Value>) -> Result<()> {
        let ls = self.local_storage();
        for (k, v) in items {
            let s = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            ls.set_item(k, &s).await?;
        }
        Ok(())
    }

    /// Python: `Driver.delete_local_storage()` — local **and** session storage.
    pub async fn delete_local_storage(&self) -> Result<()> {
        self.run_js("window.localStorage.clear();", None).await?;
        self.run_js("window.sessionStorage.clear();", None).await?;
        Ok(())
    }

    /// Python: `Driver.get_cookies_and_local_storage()` → `{"cookies": [...], "local_storage": {...}}`.
    pub async fn get_cookies_and_local_storage(&self) -> Result<Value> {
        Ok(
            json!({"cookies": self.get_cookies().await?, "local_storage": self.get_local_storage().await?}),
        )
    }

    /// Python: `Driver.add_cookies_and_local_storage(site_data)`.
    pub async fn add_cookies_and_local_storage(&self, site_data: &Value) -> Result<()> {
        let cookies = site_data["cookies"].as_array().cloned().unwrap_or_default();
        self.add_cookies(&cookies).await?;
        if let Some(ls) = site_data["local_storage"].as_object() {
            self.add_local_storage(ls).await?;
        }
        Ok(())
    }

    /// Python: `Driver.delete_cookies_and_local_storage()`.
    pub async fn delete_cookies_and_local_storage(&self) -> Result<()> {
        self.delete_cookies().await?;
        self.delete_local_storage().await
    }

    /// Python: `driver.profile` (getter) — requires the `profile` option (`NoProfileException` otherwise).
    pub fn profile(&self) -> Result<Profile> {
        let name = self.config().cfg.profile.clone().ok_or(Error::NoProfile)?;
        Profile::open(&name)
    }

    /// Python: `driver.profile = value` — `None` deletes the profile, a map replaces it.
    pub fn set_profile(&self, value: Option<Map<String, Value>>) -> Result<()> {
        let name = self.config().cfg.profile.clone().ok_or(Error::NoProfile)?;
        match value {
            None => Profiles::delete_profile(&name),
            Some(m) => Profiles::set_profile(&name, m),
        }
    }

    // ------------------------------------------------------------------ downloads & screenshots

    /// Python: `Driver.download_file(url, filename=None)` — downloads into `output/downloads/` through the page
    /// (cookies and session included) and waits until the file is complete (Python returns immediately).
    pub async fn download_file(&self, url: &str, filename: Option<&str>) -> Result<String> {
        paths::allow_downloads(&self.tab()).await?;
        let name = match filename {
            Some(f) if !f.is_empty() => f.to_string(),
            _ => chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string(),
        };
        let (abs, shown) = paths::get_download_filename(&name)?;
        let _ = std::fs::remove_file(&abs);
        let script = r#"
            return (async () => {
              const response = await fetch(args.url);
              const blob = await response.blob();
              const href = URL.createObjectURL(blob);
              const a = document.createElement('a');
              a.href = href;
              a.download = args.name;
              document.body.appendChild(a);
              a.click();
              setTimeout(() => { document.body.removeChild(a); window.URL.revokeObjectURL(href); }, 500);
              return true;
            })();"#;
        self.run_js(script, Some(&json!({"url": url, "name": name})))
            .await?;
        // Chrome writes `<name>.crdownload` first; the final name appears when the download completes.
        let start = Instant::now();
        while !abs.exists() {
            if start.elapsed() > Duration::from_secs(120) {
                return Err(Error::Timeout(format!(
                    "Download of {url} did not finish within 120 seconds"
                )));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        println!("View downloaded file at {shown}");
        Ok(abs.display().to_string())
    }

    /// Python: `Driver.save_element_screenshot(selector, filename, wait)`.
    pub async fn save_element_screenshot(
        &self,
        selector: &str,
        filename: &str,
        wait: Option<f64>,
    ) -> Result<String> {
        self.wait_for_element(selector, wait)
            .await?
            .save_screenshot(filename)
            .await
    }

    /// Python: `Driver.download_element_video(selector, filename, wait_for_download_completion, duration, wait)`.
    pub async fn download_element_video(
        &self,
        selector: &str,
        filename: &str,
        wait_for_completion: bool,
        duration: Option<f64>,
        wait: Option<f64>,
    ) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .download_video(filename, wait_for_completion, duration)
            .await
    }

    /// Python: `Driver.is_element_video_downloaded(selector, wait)`.
    pub async fn is_element_video_downloaded(
        &self,
        selector: &str,
        filename: &str,
        wait: Option<f64>,
    ) -> Result<bool> {
        self.wait_for_element(selector, wait)
            .await?
            .is_video_downloaded(filename)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_selectors_match_python() {
        assert_eq!(input_for_selector("checkbox", "a"), "input[id='a']");
        assert_eq!(
            input_for_selector("text", "a"),
            "input[id='a'], textarea[id='a']"
        );
        assert_eq!(
            input_for_selector("any", "a'b"),
            "input[id='a\\'b'], textarea[id='a\\'b'], select[id='a\\'b']".replace("\\\\", "\\")
        );
        assert_eq!(inside_input_selector("any"), "input,textarea,select");
    }

    #[test]
    fn random_names_are_letters() {
        let s = random_string(32);
        assert_eq!(s.len(), 32);
        assert!(s.chars().all(|c| c.is_ascii_alphabetic()));
    }
}
