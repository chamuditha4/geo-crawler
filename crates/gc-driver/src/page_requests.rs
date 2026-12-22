//! Python: `botasaurus_driver/requests.py` — `driver.requests`: HTTP requests made by **`fetch()` inside the
//! page**, so they carry the page's cookies, TLS session and origin. Arguments are passed as JSON (Python splices
//! URLs into the script text, which breaks on quotes).
//!
//! Deviation (PARITY.md): Python's `get_many_simultaneous` never awaits its workers and always returns empty
//! results (upstream bug); this implements the documented behaviour.

use crate::driver::Driver;
use gc_utils::{Error, Result};
use serde_json::{json, Map, Value};

/// Python: `DEFAULT_TIMEOUT` (seconds).
pub const DEFAULT_TIMEOUT: f64 = 15.0;

/// Keyword arguments shared by every in-page request.
#[derive(Debug, Clone)]
pub struct RequestOpts {
    pub headers: Option<Map<String, Value>>,
    pub referer: Option<String>,
    /// Seconds; `None` disables the abort signal.
    pub timeout: Option<f64>,
}

impl Default for RequestOpts {
    fn default() -> Self {
        RequestOpts {
            headers: None,
            referer: None,
            timeout: Some(DEFAULT_TIMEOUT),
        }
    }
}

impl RequestOpts {
    pub fn headers<K: Into<String>, V: Into<String>>(
        mut self,
        h: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        self.headers = Some(
            h.into_iter()
                .map(|(k, v)| (k.into(), Value::String(v.into())))
                .collect(),
        );
        self
    }
    pub fn referer(mut self, r: impl Into<String>) -> Self {
        self.referer = Some(r.into());
        self
    }
    pub fn timeout(mut self, t: Option<f64>) -> Self {
        self.timeout = t;
        self
    }
    fn args(&self) -> Result<Map<String, Value>> {
        let mut a = Map::new();
        if let Some(t) = self.timeout {
            if t.is_nan() || t <= 0.0 {
                return Err(Error::Value(
                    "timeout must be a positive number of seconds.".into(),
                ));
            }
            a.insert("timeout".into(), json!(t));
        }
        if let Some(h) = &self.headers {
            a.insert("headers".into(), Value::Object(h.clone()));
        }
        if let Some(r) = &self.referer {
            a.insert("referer".into(), json!(r));
        }
        Ok(a)
    }
}

/// Python: the `requests.Response` the in-page fetch is converted into.
#[derive(Debug, Clone)]
pub struct PageResponse {
    pub status_code: u16,
    pub reason: String,
    pub url: String,
    pub request_url: String,
    /// Lower-cased names (the `fetch` API lower-cases them).
    pub headers: Map<String, Value>,
    /// From `document.cookie` (HttpOnly cookies are not visible to scripts).
    pub cookies: Map<String, Value>,
    pub text: String,
}

impl PageResponse {
    pub fn ok(&self) -> bool {
        self.status_code < 400
    }
    pub fn json(&self) -> Result<Value> {
        Ok(serde_json::from_str(&self.text)?)
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_lowercase())
            .and_then(Value::as_str)
    }
}

fn status_message(code: u16) -> &'static str {
    match code {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Unknown Status",
    }
}

/// Python: `_convert_to_requests_response(gr, raise_fetch_exception)`.
fn convert(gr: &Value, raise: bool) -> Result<PageResponse> {
    if let Some(err) = gr["error"].as_str().filter(|e| !e.is_empty()) {
        if raise {
            return Err(Error::Driver(err.to_string()));
        }
        return Ok(PageResponse {
            status_code: 500,
            reason: err.to_string(),
            url: gr["final_url"].as_str().unwrap_or("").to_string(),
            request_url: gr["request_url"].as_str().unwrap_or("").to_string(),
            headers: Map::new(),
            cookies: Map::new(),
            text: format!("500 ({err})"),
        });
    }
    let code = gr["status_code"].as_u64().unwrap_or(0) as u16;
    let reason = gr["status_message"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| status_message(code))
        .to_string();
    Ok(PageResponse {
        status_code: code,
        reason,
        url: gr["final_url"].as_str().unwrap_or("").to_string(),
        request_url: gr["request_url"].as_str().unwrap_or("").to_string(),
        headers: gr["headers"].as_object().cloned().unwrap_or_default(),
        cookies: gr["cookies"].as_object().cloned().unwrap_or_default(),
        text: gr["result"].as_str().unwrap_or("").to_string(),
    })
}

/// The fetch helper shared by every template. `fetch_fn` is `window.fetch`, or the native copy kept by
/// `prevent_fetch_spying`. Navigation-style headers are Python's GET defaults.
fn prelude(fetch_fn: &str, navigation: bool, method: &str, with_body: bool) -> String {
    let nav = if navigation {
        r#""priority": "u=0, i", "sec-fetch-dest": "document", "sec-fetch-mode": "navigate", "sec-fetch-site": "same-origin", "sec-fetch-user": "?1", "upgrade-insecure-requests": "1","#
    } else {
        ""
    };
    format!(
        r#"
const fetchData = (url) => {{
  const opts = {{
    headers: {{ {nav} ...(args.headers || {{}}) }},
    referrerPolicy: "strict-origin-when-cross-origin",
    body: {body},
    method: "{method}",
    mode: "cors",
    credentials: "include",
  }};
  if (args.referer != null) opts.referrer = args.referer;
  if (args.timeout != null) opts.signal = AbortSignal.timeout(args.timeout * 1000);
  return {fetch_fn}(url, opts)
    .then(response => response.text().then(text => ({{
      error: null,
      status_code: response.status,
      status_message: response.statusText,
      result: text,
      headers: Object.fromEntries(response.headers.entries()),
      final_url: response.url,
      request_url: url,
      cookies: document.cookie.split(';').reduce((c, kv) => {{
        const i = kv.indexOf('=');
        if (i > 0) c[kv.slice(0, i).trim()] = kv.slice(i + 1).trim();
        return c;
      }}, {{}}),
    }})))
    .catch(error => ({{ final_url: url, request_url: url, error: error.toString() }}));
}};
"#,
        body = if with_body { "args.body" } else { "null" },
    )
}

const SIMULTANEOUS: &str = r#"
return (async () => {
const urls = args.links.slice();
const responses = [];
const errors = [];
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
async function worker() {
  while (urls.length > 0) {
    const url = urls.shift();
    const r = await fetchData(url);
    const valid = (r.status_code === 200 || r.status_code === 404) && !r.error;
    if (valid) {
      responses.push(r);
      if (args.wait) await sleep(args.wait * 1000);
    } else {
      errors.push(url);
      if (!r.error) return; // an HTTP error status stops this worker (Python semantics)
    }
  }
}
const workers = [];
for (let i = 0; i < args.workers; i++) workers.push(worker());
await Promise.all(workers);
errors.push(...urls);
return { responses, errors_links: errors };
})();
"#;

/// Python: `driver.requests`.
#[derive(Clone)]
pub struct PageRequests {
    pub(crate) driver: Driver,
}

impl PageRequests {
    async fn run(&self, script: &str, args: Map<String, Value>) -> Result<Value> {
        // Python retries when the page navigates while the request is in flight.
        for _ in 0..5 {
            match self
                .driver
                .run_js(script, Some(&Value::Object(args.clone())))
                .await
            {
                Err(e)
                    if e.to_string()
                        .contains("Inspected target navigated or closed") =>
                {
                    println!("The page was closed or navigated away, Retrying");
                }
                r => return r,
            }
        }
        Err(Error::Driver(
            "The page kept navigating away while the request was running".into(),
        ))
    }

    fn fetch_fn(&self) -> String {
        match self.driver.native_fetch() {
            Some(n) => format!("window.{n}"),
            None => "window.fetch".to_string(),
        }
    }

    /// Python: `driver.requests.get(url, headers=None, referer=None, timeout=15)`.
    pub async fn get(&self, url: &str, o: &RequestOpts) -> Result<PageResponse> {
        let mut args = o.args()?;
        args.insert("url".into(), json!(url));
        let script = format!(
            "{}\nreturn fetchData(args.url);",
            prelude(&self.fetch_fn(), true, "GET", false)
        );
        convert(&self.run(&script, args).await?, true)
    }

    /// Python: `driver.requests.post(url, data=None, headers=None, referer=None, timeout=15)`. An object/array
    /// body is sent as JSON (`content-type: application/json;charset=UTF-8` unless you set one).
    pub async fn post(
        &self,
        url: &str,
        data: Option<&Value>,
        o: &RequestOpts,
    ) -> Result<PageResponse> {
        let mut o = o.clone();
        let body = match data {
            None | Some(Value::Null) => Value::Null,
            Some(v @ (Value::Object(_) | Value::Array(_))) => {
                let mut h = Map::new();
                h.insert(
                    "content-type".into(),
                    json!("application/json;charset=UTF-8"),
                );
                h.extend(o.headers.take().unwrap_or_default());
                o.headers = Some(h);
                json!(gc_utils::py_json_dumps(v))
            }
            Some(Value::String(s)) => json!(s),
            Some(other) => json!(other.to_string()),
        };
        let mut args = o.args()?;
        args.insert("url".into(), json!(url));
        args.insert("body".into(), body);
        let script = format!(
            "{}\nreturn fetchData(args.url);",
            prelude(&self.fetch_fn(), false, "POST", true)
        );
        convert(&self.run(&script, args).await?, true)
    }

    /// Python: `driver.requests.get_many(urls, ...)` — all at once; failures become `500` responses.
    pub async fn get_many(&self, urls: &[&str], o: &RequestOpts) -> Result<Vec<PageResponse>> {
        let mut args = o.args()?;
        args.insert("links".into(), json!(urls));
        let script = format!(
            "{}\nreturn Promise.all(args.links.map(fetchData));",
            prelude(&self.fetch_fn(), true, "GET", false)
        );
        let data = self.run(&script, args).await?;
        data.as_array()
            .ok_or_else(|| {
                Error::Driver(
                    data["error"]
                        .as_str()
                        .unwrap_or("get_many failed")
                        .to_string(),
                )
            })?
            .iter()
            .map(|x| convert(x, false))
            .collect()
    }

    /// Python: `driver.requests.get_many_simultaneous(urls, parallel=10, request_interval=None, ...)` — a pool of
    /// `parallel` workers; returns `(responses, failed_links)`.
    pub async fn get_many_simultaneous(
        &self,
        urls: &[&str],
        parallel: usize,
        request_interval: Option<f64>,
        o: &RequestOpts,
    ) -> Result<(Vec<PageResponse>, Vec<String>)> {
        let n = if parallel <= 1 {
            1
        } else {
            urls.len().min(parallel)
        };
        let mut args = o.args()?;
        args.insert("links".into(), json!(urls));
        args.insert("workers".into(), json!(n));
        args.insert("wait".into(), json!(request_interval));
        let script = format!(
            "{}\n{}",
            prelude(&self.fetch_fn(), true, "GET", false),
            SIMULTANEOUS
        );
        let data = self.run(&script, args).await?;
        let responses = data["responses"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|x| convert(x, false))
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        let errors = data["errors_links"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|u| u.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        Ok((responses, errors))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_becomes_500_response() {
        let r = convert(
            &json!({"error": "TypeError: Failed to fetch", "final_url": "u", "request_url": "u"}),
            false,
        )
        .unwrap();
        assert_eq!(
            (r.status_code, r.text.as_str()),
            (500, "500 (TypeError: Failed to fetch)")
        );
        assert!(convert(&json!({"error": "boom"}), true).is_err());
    }

    #[test]
    fn status_message_fallback() {
        let r = convert(&json!({"status_code": 404, "status_message": "", "result": "x", "headers": {}, "cookies": {}}), true).unwrap();
        assert_eq!(r.reason, "Not Found");
        assert!(!r.ok());
    }

    #[test]
    fn opts_reject_bad_timeout() {
        assert!(RequestOpts::default().timeout(Some(0.0)).args().is_err());
        assert!(RequestOpts::default()
            .timeout(None)
            .args()
            .unwrap()
            .get("timeout")
            .is_none());
    }
}
