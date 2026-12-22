//! Network interception. Python: `before_request_sent`, `after_response_received`, `collect_response(s)`,
//! `Responses`, `Response` (driver.py) and `Tab.add_handler`.
//!
//! Handlers run on a background task subscribed to the tab's `Network` event bus (CLAUDE.md §4.5: one
//! lock-free broadcast per domain). `Network.enable` is sent once when the first handler is added.

use crate::tab::Tab;
use base64::Engine;
use gc_utils::{Error, Result};
use serde_json::{json, Value};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};

/// Python: the `Response` returned by `collect_response` (not an HTTP client response).
#[derive(Debug, Clone, PartialEq)]
pub struct DriverResponse {
    pub request_id: String,
    /// `None` when Chrome has no body for the request (redirects, cached, failed).
    pub content: Option<String>,
    pub is_base_64: bool,
}

impl DriverResponse {
    /// Python: `Response.to_dict()`.
    pub fn to_dict(&self) -> Value {
        json!({"request_id": self.request_id, "content": self.content, "is_base_64": self.is_base_64})
    }

    /// Python: `Response.get_decoded_content()` as bytes (base64 decoded when needed).
    pub fn get_decoded_bytes(&self) -> Result<Option<Vec<u8>>> {
        match &self.content {
            None => Ok(None),
            Some(c) if self.is_base_64 => base64::engine::general_purpose::STANDARD
                .decode(c)
                .map(Some)
                .map_err(|e| Error::Value(format!("Error decoding base64 content: {e}"))),
            Some(c) => Ok(Some(c.as_bytes().to_vec())),
        }
    }

    /// Python: `Response.get_decoded_content()` as text.
    pub fn get_decoded_content(&self) -> Result<Option<String>> {
        match self.get_decoded_bytes()? {
            None => Ok(None),
            Some(b) => String::from_utf8(b)
                .map(Some)
                .map_err(|e| Error::Value(format!("Error decoding base64 content: {e}"))),
        }
    }

    /// Python: `Response.get_json_content()`.
    pub fn get_json_content(&self) -> Result<Value> {
        let text = self
            .get_decoded_content()?
            .ok_or_else(|| Error::Value("Error decoding JSON content: no content".into()))?;
        serde_json::from_str(&text)
            .map_err(|e| Error::Value(format!("Error decoding JSON content: {e}")))
    }
}

/// Python: `Responses` — a list of request ids filled by a handler and collected later.
#[derive(Clone)]
pub struct Responses {
    pub(crate) tab: Tab,
    ids: Arc<Mutex<Vec<String>>>,
}

impl Responses {
    pub(crate) fn new(tab: Tab) -> Self {
        Responses {
            tab,
            ids: Arc::new(Mutex::new(Vec::new())),
        }
    }
    pub fn append(&self, request_id: &str) {
        self.ids.lock().unwrap().push(request_id.to_string());
    }
    pub fn ids(&self) -> Vec<String> {
        self.ids.lock().unwrap().clone()
    }
    pub fn len(&self) -> usize {
        self.ids.lock().unwrap().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Python: `Responses.clear()`.
    pub fn clear(&self) {
        self.ids.lock().unwrap().clear();
    }
    /// Python: `Responses.collect()`.
    pub async fn collect(&self) -> Result<Vec<DriverResponse>> {
        let mut out = Vec::new();
        for id in self.ids() {
            out.push(collect_response(&self.tab, &id).await?);
        }
        Ok(out)
    }
}

/// Python: `Driver.collect_response(request_id)`.
pub(crate) async fn collect_response(tab: &Tab, request_id: &str) -> Result<DriverResponse> {
    match tab
        .send("Network.getResponseBody", json!({"requestId": request_id}))
        .await
    {
        Ok(r) => Ok(DriverResponse {
            request_id: request_id.to_string(),
            content: r["body"].as_str().map(String::from),
            is_base_64: r["base64Encoded"].as_bool().unwrap_or(false),
        }),
        Err(Error::Chrome { message, .. }) if message.contains("No data found for resource") => {
            Ok(DriverResponse {
                request_id: request_id.to_string(),
                content: None,
                is_base_64: false,
            })
        }
        Err(e) => Err(e),
    }
}

/// Subscribe `handler(request_id, request_or_response, full_event)` to one `Network.*` event.
pub(crate) async fn add_handler<F>(
    tab: &Tab,
    event: &'static str,
    key: &'static str,
    handler: F,
) -> Result<()>
where
    F: Fn(&str, &Value, &Value) + Send + Sync + 'static,
{
    // Subscribe before enabling so no event is missed.
    let mut rx = tab.connection().subscribe("Network");
    tab.send("Network.enable", json!({})).await?;
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) if ev.method == event => {
                    let id = ev.params["requestId"].as_str().unwrap_or("").to_string();
                    let r = std::panic::catch_unwind(AssertUnwindSafe(|| {
                        handler(&id, &ev.params[key], &ev.params)
                    }));
                    if r.is_err() {
                        // Python prints the traceback; the listener keeps running.
                        eprintln!("A {event} handler panicked");
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    Ok(())
}
