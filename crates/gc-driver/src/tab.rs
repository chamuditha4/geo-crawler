//! One page target. Python: `core/tab.py`.
//!
//! Stealth (CLAUDE.md §4.5): JS is evaluated with `Runtime.evaluate` **without** `Runtime.enable`,
//! and selectors use the DOM domain with a depth-0 document (no full-tree dump per query, which
//! also keeps memory flat on huge pages).

use crate::element::Element;
use crate::paths::{create_screenshot_filename, default_screenshot_name};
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

fn is_missing_node(e: &Error) -> bool {
    matches!(e, Error::Chrome { message, .. }
        if message.contains("Could not find node") || message.contains("No node") || message.contains("Cannot find context"))
}

impl Tab {
    pub(crate) fn new(conn: Arc<Connection>, target_id: String) -> Self {
        Tab { conn, target_id }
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

    async fn root_node_id(&self) -> Result<i64> {
        let d = self
            .conn
            .send("DOM.getDocument", json!({"depth": 0}))
            .await?;
        Ok(d["root"]["nodeId"].as_i64().unwrap_or(0))
    }

    pub(crate) async fn describe(&self, node_id: i64) -> Result<Element> {
        let d = self
            .conn
            .send("DOM.describeNode", json!({"nodeId": node_id}))
            .await?;
        Ok(Element::from_node(self.clone(), &d["node"]))
    }

    /// Python: `Tab.query_selector` (single attempt). A document destroyed by navigation yields `None`.
    pub async fn query_selector(&self, selector: &str) -> Result<Option<Element>> {
        let root = match self.root_node_id().await {
            Ok(r) => r,
            Err(e) if is_missing_node(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let r = match self
            .conn
            .send(
                "DOM.querySelector",
                json!({"nodeId": root, "selector": selector.trim()}),
            )
            .await
        {
            Ok(r) => r,
            Err(e) if is_missing_node(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        match r["nodeId"].as_i64() {
            Some(id) if id != 0 => match self.describe(id).await {
                Ok(el) => Ok(Some(el)),
                Err(e) if is_missing_node(&e) => Ok(None),
                Err(e) => Err(e),
            },
            _ => Ok(None),
        }
    }

    /// Python: `Tab.query_selector_all` (single attempt).
    pub async fn query_selector_all(&self, selector: &str) -> Result<Vec<Element>> {
        let ids = match self.query_ids(selector).await? {
            Some(ids) => ids,
            None => return Ok(vec![]),
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            match self.describe(id).await {
                Ok(el) => out.push(el),
                Err(e) if is_missing_node(&e) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    async fn query_ids(&self, selector: &str) -> Result<Option<Vec<i64>>> {
        let root = match self.root_node_id().await {
            Ok(r) => r,
            Err(e) if is_missing_node(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        match self
            .conn
            .send(
                "DOM.querySelectorAll",
                json!({"nodeId": root, "selector": selector.trim()}),
            )
            .await
        {
            Ok(r) => Ok(Some(
                r["nodeIds"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default(),
            )),
            Err(e) if is_missing_node(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Python: `Tab.query_selector_count` (single attempt).
    pub async fn query_selector_count(&self, selector: &str) -> Result<usize> {
        Ok(self.query_ids(selector).await?.map_or(0, |v| v.len()))
    }

    /// Python: `wait_for_result` — try once; if `wait` is set, poll until found or timeout (then `None`).
    async fn poll<T, F, Fut>(&self, wait: Option<f64>, mut f: F) -> Result<Option<T>>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<Option<T>>>,
    {
        let start = Instant::now();
        let mut r = f().await?;
        if let Some(t) = wait.filter(|t| *t > 0.0) {
            while r.is_none() {
                if start.elapsed().as_secs_f64() > t {
                    return Ok(None);
                }
                tokio::time::sleep(POLL).await;
                r = f().await?;
            }
        }
        Ok(r)
    }

    /// Python: `Tab.select(selector, timeout)`.
    pub async fn select(&self, selector: &str, wait: Option<f64>) -> Result<Option<Element>> {
        self.poll(wait, || self.query_selector(selector)).await
    }

    /// Python: `Tab.select_all(selector, timeout)`.
    pub async fn select_all(&self, selector: &str, wait: Option<f64>) -> Result<Vec<Element>> {
        Ok(self
            .poll(wait, || async {
                Ok(Some(self.query_selector_all(selector).await?).filter(|v| !v.is_empty()))
            })
            .await?
            .unwrap_or_default())
    }

    /// Python: `Tab.count_select(selector, timeout)`.
    pub async fn count(&self, selector: &str, wait: Option<f64>) -> Result<usize> {
        Ok(self
            .poll(wait, || async {
                Ok(Some(self.query_selector_count(selector).await?).filter(|n| *n > 0))
            })
            .await?
            .unwrap_or(0))
    }

    /// Python: `Tab.wait_for(selector, timeout)` — raises `ElementWithSelectorNotFoundException`.
    pub async fn wait_for(&self, selector: &str, wait: Option<f64>) -> Result<Element> {
        self.select(selector, wait)
            .await?
            .ok_or_else(|| Error::ElementWithSelectorNotFound(selector.to_string()))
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
        let script = if wait_for_complete_page_load {
            "return document.readyState === 'complete'"
        } else {
            "return document.readyState === 'interactive' || document.readyState === 'complete'"
        };
        let start = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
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

/// Polling interval for `wait=` selectors. Python sleeps 0.5 s; 0.1 s finds elements faster at the
/// cost of a few more local CDP round trips (logged in PARITY.md).
const POLL: Duration = Duration::from_millis(100);
