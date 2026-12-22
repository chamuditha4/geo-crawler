//! One page target. Python: `core/tab.py`.
//!
//! Stealth (CLAUDE.md §4.5): JS is evaluated with `Runtime.evaluate` **without** `Runtime.enable`,
//! and selectors use the DOM domain with a depth-0 document (no full-tree dump per query, which
//! also keeps memory flat on huge pages).

use crate::element::Element;
use crate::human::HumanShared;
use crate::paths::{create_screenshot_filename, default_screenshot_name};
use crate::scope::Scope;
use base64::Engine;
use gc_cdp::Connection;
use gc_utils::{Error, Result};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A connection to one page target.
#[derive(Clone)]
pub struct Tab {
    pub(crate) conn: Arc<Connection>,
    pub(crate) target_id: String,
    /// Connections to out-of-process iframe targets of this page, by frame id (see [`Tab::frame_tab`]).
    frame_tabs: Arc<std::sync::Mutex<std::collections::HashMap<String, Tab>>>,
    /// The driver's human-mode state, so `Element::click()` can honour it (Python: `Element._driver`).
    pub(crate) human: Option<Arc<HumanShared>>,
}

/// Python: `make_core_string` + the IIFE in `Tab.evaluate`. `args` are passed as a properly escaped
/// JSON string literal (Python splices them with string replacement, which breaks on quotes).
pub(crate) fn build_expression(script: &str, args: Option<&Value>) -> (String, String) {
    let core = match args {
        Some(a) => {
            let lit = serde_json::to_string(&a.to_string()).expect("string serialises");
            format!("const args = JSON.parse({lit}); {script}")
        }
        None => script.to_string(),
    };
    let expr = format!(
        "(() => {{\nconst resp = (() => {{ {core} }})()\nif (resp instanceof Promise) {{\n    return new Promise((resolve, reject) => {{\n        return resp.then(x => resolve(JSON.stringify({{ \"x\": x }}))).catch(reject)\n    }})\n}} else {{\n    return JSON.stringify({{ \"x\": resp }})\n}}\n}})()"
    );
    (expr, core)
}

/// Python: `util.handle_exception` / `JavascriptException`.
pub(crate) fn js_error(core: &str, details: &Value) -> Error {
    let ex = &details["exception"];
    match ex["className"].as_str() {
        Some("SyntaxError") => Error::JavascriptSyntax(format!(
            "Syntax Error in the following code:\n\n{core}\nPlease review the syntax and run again."
        )),
        Some("ReferenceError") => Error::Javascript(format!(
            "ReferenceError in the following code:\n\n{core}\nPlease review the code and run again."
        )),
        _ => {
            // `description` is empty for rejections with a plain value (`reject("boom")`): use the value.
            let msg = ex["description"]
                .as_str()
                .filter(|d| !d.is_empty())
                .map(String::from)
                .or_else(|| {
                    ex["value"]
                        .as_str()
                        .map(|v| format!("Uncaught (in promise) {v}"))
                })
                .or_else(|| details["text"].as_str().map(String::from))
                .unwrap_or_else(|| "JavaScript error".to_string());
            Error::Javascript(msg)
        }
    }
}

impl Tab {
    pub(crate) fn new(conn: Arc<Connection>, target_id: String) -> Self {
        Tab {
            conn,
            target_id,
            frame_tabs: Arc::default(),
            human: None,
        }
    }

    /// This tab without the human-mode link (what `HumanShared` stores, to avoid a reference cycle).
    pub(crate) fn plain(&self) -> Tab {
        Tab {
            human: None,
            ..self.clone()
        }
    }

    pub(crate) fn with_human(mut self, h: Arc<HumanShared>) -> Tab {
        self.human = Some(h);
        self
    }

    /// The driver's human mode, when it is currently on.
    pub(crate) fn active_human(&self) -> Option<&Arc<HumanShared>> {
        self.human.as_ref().filter(|h| h.is_enabled())
    }

    /// Python: `Tab.perform_get_element_at_point` — the deepest node at viewport `(x, y)`; one retry after a
    /// second when the layout has not settled ("No node found").
    pub(crate) async fn element_at_point_once(&self, x: f64, y: f64) -> Result<Option<Element>> {
        let _ = self.send("DOM.getDocument", json!({"depth": 0})).await?;
        let (cx, cy) = (x.ceil() as i64, y.ceil() as i64);
        for attempt in 0..2 {
            match self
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
                    let d = self
                        .send("DOM.describeNode", json!({"backendNodeId": b}))
                        .await?;
                    return Ok(Some(Element::from_node(
                        self.clone(),
                        &d["node"],
                        Arc::new(Vec::new()),
                        None,
                    )));
                }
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

    /// The tab of an **out-of-process iframe** (cross-site frames get their own target; its id equals the
    /// iframe element's `frameId`). `None` when the frame lives in this page's process. Python: `IframeTab`.
    pub(crate) async fn frame_tab(&self, frame_id: &str) -> Result<Option<Tab>> {
        if let Some(t) = self.frame_tabs.lock().unwrap().get(frame_id) {
            if !t.conn.is_closed() {
                return Ok(Some(t.clone()));
            }
        }
        let targets = self.send("Target.getTargets", json!({})).await?;
        let known = targets["targetInfos"].as_array().is_some_and(|a| {
            a.iter()
                .any(|t| t["targetId"] == frame_id && t["type"] == "iframe")
        });
        if !known {
            return Ok(None);
        }
        let url = self.conn.url();
        let base = url.split("/devtools/").next().unwrap_or(url);
        let conn = Connection::connect(&format!("{base}/devtools/page/{frame_id}")).await?;
        let tab = Tab {
            conn,
            target_id: frame_id.to_string(),
            frame_tabs: Arc::default(),
            human: self.human.clone(),
        };
        self.frame_tabs
            .lock()
            .unwrap()
            .insert(frame_id.to_string(), tab.clone());
        Ok(Some(tab))
    }

    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    /// Raw CDP command on this tab. Python: `Driver.run_cdp_command`.
    pub async fn send(&self, method: &str, params: Value) -> Result<Value> {
        self.conn.send(method, params).await
    }

    pub fn connection(&self) -> &Arc<Connection> {
        &self.conn
    }

    /// Python: `Tab.evaluate(script, args, await_promise=True)` — `script` is a function *body*
    /// (use `return`).
    pub async fn evaluate(&self, script: &str, args: Option<&Value>) -> Result<Value> {
        let (expr, core) = build_expression(script, args);
        let r = self
            .conn
            .send(
                "Runtime.evaluate",
                json!({"expression": expr, "userGesture": true, "awaitPromise": true, "returnByValue": true}),
            )
            .await?;
        if let Some(d) = r.get("exceptionDetails") {
            return Err(js_error(&core, d));
        }
        match r["result"]["value"].as_str() {
            Some(s) => Ok(serde_json::from_str::<Value>(s)?
                .get("x")
                .cloned()
                .unwrap_or(Value::Null)),
            None => Ok(Value::Null),
        }
    }

    /// The page-level selection scope (document root).
    pub fn scope(&self) -> Scope {
        Scope::page(self.clone())
    }

    /// Python: `Tab.query_selector` (single attempt). A document destroyed by navigation yields `None`.
    pub async fn query_selector(&self, selector: &str) -> Result<Option<Element>> {
        self.scope().query_selector(selector).await
    }

    /// Python: `Tab.query_selector_all` (single attempt).
    pub async fn query_selector_all(&self, selector: &str) -> Result<Vec<Element>> {
        self.scope().query_selector_all(selector, None).await
    }

    /// Python: `Tab.query_selector_count` (single attempt).
    pub async fn query_selector_count(&self, selector: &str) -> Result<usize> {
        self.scope().query_selector_count(selector).await
    }

    /// Python: `Tab.select(selector, timeout)`.
    pub async fn select(&self, selector: &str, wait: Option<f64>) -> Result<Option<Element>> {
        self.scope().select(selector, wait).await
    }

    /// Python: `Tab.select_all(selector, timeout)`.
    pub async fn select_all(&self, selector: &str, wait: Option<f64>) -> Result<Vec<Element>> {
        self.scope().select_all(selector, wait).await
    }

    /// Python: `Tab.count_select(selector, timeout)`.
    pub async fn count(&self, selector: &str, wait: Option<f64>) -> Result<usize> {
        self.scope().count(selector, wait).await
    }

    /// Python: `Tab.wait_for(selector, timeout)` — raises `ElementWithSelectorNotFoundException`.
    pub async fn wait_for(&self, selector: &str, wait: Option<f64>) -> Result<Element> {
        self.scope().wait_for_element(selector, wait).await
    }

    /// Python: `Tab.get_content()` — the document's outer HTML.
    pub async fn content(&self) -> Result<String> {
        let d = self
            .conn
            .send("DOM.getDocument", json!({"depth": 0}))
            .await?;
        let id = d["root"]["backendNodeId"].as_i64().unwrap_or(0);
        let r = self
            .conn
            .send("DOM.getOuterHTML", json!({"backendNodeId": id}))
            .await?;
        Ok(r["outerHTML"].as_str().unwrap_or_default().to_string())
    }

    /// Python: `solve_cloudflare_captcha.wait_till_document_is_ready(tab, wait_for_complete_page_load, timeout)`.
    pub async fn wait_till_document_is_ready(
        &self,
        wait_for_complete_page_load: bool,
        timeout: f64,
    ) -> Result<()> {
        self.wait_till_document_is_ready_with(
            wait_for_complete_page_load,
            timeout,
            Duration::from_millis(100),
        )
        .await
    }

    /// [`Tab::wait_till_document_is_ready`] with a custom poll interval (Python: `sleep(0.1)`).
    pub async fn wait_till_document_is_ready_with(
        &self,
        wait_for_complete_page_load: bool,
        timeout: f64,
        poll: Duration,
    ) -> Result<()> {
        let script = if wait_for_complete_page_load {
            "return document.readyState === 'complete'"
        } else {
            "return document.readyState === 'interactive' || document.readyState === 'complete'"
        };
        let start = Instant::now();
        loop {
            tokio::time::sleep(poll).await;
            match self.evaluate(script, None).await {
                Ok(Value::Bool(true)) => return Ok(()),
                Ok(_) => {}
                Err(e) => println!("An exception occurred {e}"),
            }
            if start.elapsed().as_secs_f64() > timeout {
                return Err(Error::Timeout(format!(
                    "Document did not become ready within {timeout} seconds"
                )));
            }
        }
    }

    /// Python: `Tab.save_screenshot(filename, format="png", full_page=False)`.
    /// Returns the path written; prints `View screenshot at <path>`.
    pub async fn save_screenshot(&self, filename: Option<&str>) -> Result<String> {
        let name = match filename {
            Some(f) if !f.trim().is_empty() => f.to_string(),
            Some(f) => return Err(Error::InvalidFilename(f.to_string())),
            None => default_screenshot_name(),
        };
        let (path, shown) = create_screenshot_filename(&name)?;
        let r = self
            .conn
            .send(
                "Page.captureScreenshot",
                json!({"format": "png", "captureBeyondViewport": true}),
            )
            .await?;
        let data = r["data"]
            .as_str()
            .filter(|d| !d.is_empty())
            .ok_or(Error::Screenshot)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| Error::Screenshot)?;
        tokio::fs::write(&path, bytes).await?;
        println!("View screenshot at {shown}");
        Ok(path.display().to_string())
    }

    /// Python: `Tab.block_urls(urls)` (`Network.enable` + `Network.setBlockedURLs`).
    pub async fn block_urls(&self, urls: &[&str]) -> Result<()> {
        self.conn.send("Network.enable", json!({})).await?;
        self.conn
            .send("Network.setBlockedURLs", json!({"urls": urls}))
            .await?;
        Ok(())
    }

    /// Python: `Tab.block_images_and_css`.
    pub async fn block_images_and_css(&self) -> Result<()> {
        self.block_urls(&[
            ".css", ".jpg", ".jpeg", ".png", ".webp", ".svg", ".gif", ".woff", ".pdf", ".zip",
            ".ico",
        ])
        .await
    }

    /// Python: `Tab.block_images`.
    pub async fn block_images(&self) -> Result<()> {
        self.block_urls(&[
            ".jpg", ".jpeg", ".png", ".webp", ".svg", ".gif", ".woff", ".pdf", ".zip", ".ico",
        ])
        .await
    }
}
