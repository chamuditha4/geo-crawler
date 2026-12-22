//! Python: `botasaurus_requests/request_class.py` (`Request`) + `reqs.py` / `session.py`.
//!
//! One shared `wreq` client per TLS-verification mode (connection pools are keyed by host, proxy and
//! identity inside `wreq`), so thousands of requests reuse sockets and TLS sessions: low RAM, low CPU.
//! Every request carries a complete browser identity from `wreq-util` (see `profile.rs`).

use crate::identity::{build_headers, wire_emulation, HeaderInput, Identity, Style};
use crate::profile::{parse_user_agent, profile_for, BrowserKind, Os};
use crate::response::Response;
use gc_proxy::ProxySession;
use gc_utils::{Clearance, Error, Result};
use serde::Serialize;
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use wreq::Method;

/// Python's default `timeout` (30 s).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Python's default `referer` for `get`.
pub const DEFAULT_REFERER: &str = "https://www.google.com/";
/// Responses above this size are an error instead of exhausting RAM (override with [`Request::max_body_bytes`]).
pub const DEFAULT_MAX_BODY: usize = 256 * 1024 * 1024;

/// (verifying, non-verifying) clients.
type ClientPair = (wreq::Client, wreq::Client);

fn build_clients() -> ClientPair {
    let build = |verify: bool| {
        wreq::Client::builder()
            .tls_cert_verification(verify)
            .pool_idle_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(8)
            .connect_timeout(Duration::from_secs(15))
            .gzip(true)
            .brotli(true)
            .zstd(true)
            .deflate(true)
            .build()
            .expect("wreq client")
    };
    (build(true), build(false))
}

/// The process-wide client: connection pool and TLS session cache shared by every non-isolated `Request`.
fn shared_clients() -> &'static ClientPair {
    static C: OnceLock<ClientPair> = OnceLock::new();
    C.get_or_init(build_clients)
}

fn err(e: wreq::Error) -> Error {
    if e.is_timeout() {
        Error::Timeout(e.to_string())
    } else {
        Error::Request(format!("{e}"))
    }
}

/// The scraper-facing client: what `@request` functions receive. Cheap to create.
///
/// ```no_run
/// # use gc_request::Request;
/// # async fn demo() -> gc_utils::Result<()> {
/// let req = Request::new();
/// let page = req.get("https://example.com/").param("q", "rust").send().await?;
/// println!("{} {}", page.status_code, page.soup().text());
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct Request {
    proxy: Option<String>,
    user_agent: Option<String>,
    os: Os,
    session: Option<Arc<ProxySession>>,
    clearance: Option<Clearance>,
    max_body: usize,
    /// Own pool + TLS session cache (see [`Request::isolated`]).
    isolated: Option<Arc<OnceLock<ClientPair>>>,
}

impl Default for Request {
    fn default() -> Self {
        Self::new()
    }
}

impl Request {
    /// Python: `create_request()` — no proxy, random plausible OS (fixed for the lifetime of this object).
    pub fn new() -> Self {
        Request {
            proxy: None,
            user_agent: None,
            os: Os::random(),
            session: None,
            clearance: None,
            max_body: DEFAULT_MAX_BODY,
            isolated: None,
        }
    }

    /// Python: `create_request(proxy, user_agent)`.
    pub fn with(proxy: Option<String>, user_agent: Option<String>) -> Self {
        Request {
            proxy,
            user_agent,
            ..Self::new()
        }
    }

    /// Route every call through this proxy (`http://user:pass@host:port`, `socks5://...`).
    pub fn proxy(mut self, proxy: impl Into<String>) -> Self {
        self.proxy = Some(proxy.into());
        self
    }

    /// Send this exact `User-Agent` (Python `user_agent=`). The TLS identity stays the profile's: pick a
    /// matching browser with [`Call::chrome`] / [`Call::browser`] or the pair will disagree.
    pub fn user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = Some(ua.into());
        self
    }

    /// Fix the operating system of the identity.
    pub fn os(mut self, os: Os) -> Self {
        self.os = os;
        self
    }

    /// Lease a proxy from a Proxy Timeline session: every call uses the session's *current* upstream
    /// (so mid-session rotation applies), and HTTP 403 / 429 answers ban it.
    pub fn session(mut self, s: Arc<ProxySession>) -> Self {
        self.session = Some(s);
        self.isolated()
    }

    /// Use a private connection pool and TLS session cache for this `Request` (and its clones).
    ///
    /// The default shares one pool per process, which is fastest. But a TLS session ticket obtained through
    /// one proxy / identity and resumed through another is a linking signal (`pre_shared_key` in the
    /// ClientHello), so [`Request::session`] and [`Request::with_clearance`] switch this on automatically.
    pub fn isolated(mut self) -> Self {
        self.isolated
            .get_or_insert_with(|| Arc::new(OnceLock::new()));
        self
    }

    /// Replay a browser's clearance (CLAUDE.md §4.3.3): same cookies, same user agent, same proxy, and
    /// the TLS/HTTP2 profile of that browser's Chrome version and OS. The cookies only work while the
    /// IP, UA and fingerprint stay the same — do not change them.
    pub fn with_clearance(mut self, c: Clearance) -> Self {
        if let Some((_, _, os)) = parse_user_agent(&c.user_agent) {
            self.os = os;
        }
        self.clearance = Some(c);
        self.isolated()
    }

    /// The proxy this object routes through, without credentials (session lease > explicit proxy > clearance).
    pub fn proxy_label(&self) -> Option<String> {
        let url = self
            .session
            .as_ref()
            .map(|s| s.upstream().url_with_auth())
            .or_else(|| self.proxy.clone())
            .or_else(|| self.clearance.as_ref().and_then(|c| c.proxy.clone()))?;
        gc_proxy::Upstream::parse(&url)
            .ok()
            .map(|u| u.without_auth())
    }

    /// The default user agent set on this object (`None` = the browser profile's own).
    pub fn user_agent_value(&self) -> Option<&str> {
        self.user_agent.as_deref()
    }

    /// The Proxy Timeline session behind this object, if any.
    pub fn proxy_session(&self) -> Option<&Arc<ProxySession>> {
        self.session.as_ref()
    }

    /// Reject responses larger than this many bytes (default 256 MiB).
    pub fn max_body_bytes(mut self, n: usize) -> Self {
        self.max_body = n;
        self
    }

    /// The proxy URL in use (session upstream > explicit proxy > clearance proxy).
    fn effective_proxy(&self, call: &Call) -> Option<String> {
        call.proxy
            .clone()
            .or_else(|| self.session.as_ref().map(|s| s.upstream().url_with_auth()))
            .or_else(|| self.proxy.clone())
            .or_else(|| self.clearance.as_ref().and_then(|c| c.proxy.clone()))
    }

    fn call(&self, method: Method, url: &str) -> Call<'_> {
        Call {
            req: self,
            method,
            url: url.to_string(),
            params: vec![],
            headers: vec![],
            cookies: vec![],
            form: None,
            body: None,
            json: None,
            timeout: None,
            allow_redirects: None,
            verify: None,
            browser: None,
            chrome_version: None,
            os: None,
            referer: Referer::Default,
            user_agent: None,
            proxy: None,
            style: None,
        }
    }

    /// Python: `Request.get(url, ...)` — referer defaults to Google, redirects followed.
    pub fn get(&self, url: &str) -> Call<'_> {
        self.call(Method::GET, url)
    }
    /// Python: `Request.post(url, ...)`.
    pub fn post(&self, url: &str) -> Call<'_> {
        let mut c = self.call(Method::POST, url);
        c.referer = Referer::None;
        c
    }
    /// Python: `Request.put(url, ...)`.
    pub fn put(&self, url: &str) -> Call<'_> {
        let mut c = self.call(Method::PUT, url);
        c.referer = Referer::None;
        c
    }
    /// Python: `Request.patch(url, ...)`.
    pub fn patch(&self, url: &str) -> Call<'_> {
        let mut c = self.call(Method::PATCH, url);
        c.referer = Referer::None;
        c
    }
    /// Python: `Request.delete(url, ...)` — Python does not follow redirects here.
    pub fn delete(&self, url: &str) -> Call<'_> {
        let mut c = self.call(Method::DELETE, url);
        c.referer = Referer::None;
        c.allow_redirects = Some(false);
        c
    }
    /// Python: `Request.head(url, ...)`.
    pub fn head(&self, url: &str) -> Call<'_> {
        let mut c = self.call(Method::HEAD, url);
        c.referer = Referer::None;
        c
    }
    /// Python: `Request.options(url, ...)` — Python does not follow redirects here.
    pub fn options(&self, url: &str) -> Call<'_> {
        let mut c = self.call(Method::OPTIONS, url);
        c.referer = Referer::None;
        c.allow_redirects = Some(false);
        c
    }

    /// GET and parse as HTML — Python `soupify(request.get(url))`.
    pub async fn get_soup(&self, url: &str) -> Result<gc_utils::Soup> {
        Ok(self.get(url).send().await?.soup())
    }
}

#[derive(Clone)]
enum Referer {
    /// Python's default for `get` (Google).
    Default,
    None,
    Value(String),
}

/// One HTTP call under construction (Python's keyword arguments).
pub struct Call<'a> {
    req: &'a Request,
    method: Method,
    url: String,
    params: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    cookies: Vec<(String, String)>,
    form: Option<Vec<(String, String)>>,
    body: Option<Vec<u8>>,
    json: Option<Value>,
    timeout: Option<Duration>,
    allow_redirects: Option<bool>,
    verify: Option<bool>,
    browser: Option<BrowserKind>,
    chrome_version: Option<u32>,
    os: Option<Os>,
    referer: Referer,
    user_agent: Option<String>,
    proxy: Option<String>,
    style: Option<Style>,
}

impl Call<'_> {
    /// Python: `params=`
    pub fn param(mut self, k: impl Into<String>, v: impl ToString) -> Self {
        self.params.push((k.into(), v.to_string()));
        self
    }
    pub fn params<K: Into<String>, V: ToString>(
        mut self,
        p: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        self.params
            .extend(p.into_iter().map(|(k, v)| (k.into(), v.to_string())));
        self
    }
    /// Python: `headers=`
    pub fn header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
    /// Python: `cookies=`
    pub fn cookie(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.cookies.push((k.into(), v.into()));
        self
    }
    /// Python: `data={...}` — `application/x-www-form-urlencoded`.
    pub fn form<K: Into<String>, V: ToString>(
        mut self,
        f: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        self.form = Some(
            f.into_iter()
                .map(|(k, v)| (k.into(), v.to_string()))
                .collect(),
        );
        self
    }
    /// Python: `data="raw body"` / bytes.
    pub fn body(mut self, b: impl Into<Vec<u8>>) -> Self {
        self.body = Some(b.into());
        self
    }
    /// Python: `json=`
    pub fn json(mut self, v: &impl Serialize) -> Self {
        self.json = serde_json::to_value(v).ok();
        self
    }
    /// Python: `timeout=` (seconds; default 30).
    pub fn timeout(mut self, secs: f64) -> Self {
        self.timeout = Some(Duration::from_secs_f64(secs));
        self
    }
    /// Python: `allow_redirects=`
    pub fn allow_redirects(mut self, yes: bool) -> Self {
        self.allow_redirects = Some(yes);
        self
    }
    /// Python: `verify=False` disables certificate checks.
    pub fn verify(mut self, yes: bool) -> Self {
        self.verify = Some(yes);
        self
    }
    /// Python: `browser="chrome" | "firefox"` (default firefox, like Python).
    pub fn browser(mut self, b: BrowserKind) -> Self {
        self.browser = Some(b);
        self
    }
    /// Pretend to be this exact Chrome major version (nearest available profile).
    pub fn chrome(mut self, version: u32) -> Self {
        self.browser = Some(BrowserKind::Chrome);
        self.chrome_version = Some(version);
        self
    }
    /// Python: `os="windows" | "mac" | "linux"`.
    pub fn os(mut self, os: Os) -> Self {
        self.os = Some(os);
        self
    }
    /// Python: `referer=`.
    pub fn referer(mut self, r: impl Into<String>) -> Self {
        self.referer = Referer::Value(r.into());
        self
    }
    /// Send no `Referer` at all (Python cannot do this for `get`).
    pub fn no_referer(mut self) -> Self {
        self.referer = Referer::None;
        self
    }
    /// Python: `user_agent=` for this call.
    pub fn user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = Some(ua.into());
        self
    }
    /// Python: `proxies=` for this call.
    pub fn proxy(mut self, p: impl Into<String>) -> Self {
        self.proxy = Some(p.into());
        self
    }

    /// Send it as the browser would a `fetch()`/XHR call (`sec-fetch-mode: cors`, `accept: */*`).
    /// This is the automatic choice for non-GET requests, JSON bodies and calls with an explicit `Accept`.
    pub fn fetch_style(mut self) -> Self {
        self.style = Some(Style::Fetch);
        self
    }
    /// Send it as a top-level page navigation (the automatic choice for plain GET/HEAD).
    pub fn navigation_style(mut self) -> Self {
        self.style = Some(Style::Navigation);
        self
    }

    /// Send the request.
    pub async fn send(self) -> Result<Response> {
        execute(self).await
    }
}

async fn execute(c: Call<'_>) -> Result<Response> {
    let req = c.req;
    let mut url = url::Url::parse(&c.url)
        .map_err(|e| Error::Value(format!("invalid URL {:?}: {e}", c.url)))?;
    if !c.params.is_empty() {
        url.query_pairs_mut()
            .extend_pairs(c.params.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    }

    // --- identity: clearance (the browser that earned the cookies) > call > Python default (firefox) ---
    let clr = req.clearance.as_ref();
    let from_ua = clr.and_then(|cl| parse_user_agent(&cl.user_agent));
    let (kind, version, os) = match (from_ua, c.browser) {
        (Some((k, v, o)), None) => (k, Some(v), c.os.unwrap_or(o)),
        _ => (
            c.browser.unwrap_or(BrowserKind::Firefox),
            c.chrome_version,
            c.os.unwrap_or(req.os),
        ),
    };
    let (profile, major) = profile_for(kind, version);
    let id = Identity {
        kind,
        major,
        os,
        profile,
    };

    let proxy_url = req.effective_proxy(&c);
    let pair = match &req.isolated {
        Some(own) => own.get_or_init(build_clients),
        None => shared_clients(),
    };
    let client = if c.verify == Some(false) {
        &pair.1
    } else {
        &pair.0
    };
    // TLS + HTTP/2 from the profile; the header set is built below, in the browser's wire order.
    let mut rb = client
        .request(c.method.clone(), url.as_str())
        .emulation(wire_emulation(&id))
        .default_headers(false);

    if let Some(p) = &proxy_url {
        rb = rb.proxy(
            wreq::Proxy::all(p.as_str())
                .map_err(|e| Error::Value(format!("invalid proxy: {e}")))?,
        );
    }
    rb = rb.timeout(c.timeout.unwrap_or(DEFAULT_TIMEOUT));
    rb = rb.redirect(if c.allow_redirects.unwrap_or(true) {
        wreq::redirect::Policy::limited(10)
    } else {
        wreq::redirect::Policy::none()
    });

    // --- body (serialised here so Content-Type / Content-Length sit in their browser slots) ---
    let (body, content_type): (Option<Vec<u8>>, Option<&str>) = if let Some(j) = &c.json {
        (
            Some(serde_json::to_vec(j).map_err(Error::Json)?),
            Some("application/json"),
        )
    } else if let Some(f) = &c.form {
        let enc = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(f.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .finish();
        (
            Some(enc.into_bytes()),
            Some("application/x-www-form-urlencoded"),
        )
    } else {
        (c.body.clone(), None)
    };

    // --- cookies: clearance cookies for this URL, overridden by explicit ones ---
    let mut cookie_pairs: Vec<(String, String)> = vec![];
    if let (Some(cl), Some(host)) = (clr, url.host_str()) {
        if let Some(h) = cl.cookie_header(host, url.path(), url.scheme() == "https") {
            cookie_pairs.extend(
                h.split("; ")
                    .filter_map(|p| p.split_once('='))
                    .map(|(k, v)| (k.to_string(), v.to_string())),
            );
        }
    }
    for (k, v) in &c.cookies {
        cookie_pairs.retain(|(ek, _)| ek != k);
        cookie_pairs.push((k.clone(), v.clone()));
    }
    let cookie = (!cookie_pairs.is_empty()).then(|| {
        cookie_pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    });

    // --- headers ---
    let referer = match &c.referer {
        Referer::Default => Some(DEFAULT_REFERER.to_string()),
        Referer::None => None,
        Referer::Value(r) => Some(r.clone()),
    };
    let custom: Vec<(String, String)> = c
        .headers
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
        .collect();
    let ua = c
        .user_agent
        .clone()
        .or_else(|| req.user_agent.clone())
        .or_else(|| clr.map(|cl| cl.user_agent.clone()));
    let style = c.style.unwrap_or_else(|| {
        let plain_get = matches!(c.method, Method::GET | Method::HEAD)
            && c.json.is_none()
            && !custom.iter().any(|(k, _)| k == "accept");
        if plain_get {
            Style::Navigation
        } else {
            Style::Fetch
        }
    });
    let target_origin = format!(
        "{}://{}{}",
        url.scheme(),
        url.host_str().unwrap_or(""),
        url.port().map(|p| format!(":{p}")).unwrap_or_default()
    );
    let headers = build_headers(
        &id,
        &HeaderInput {
            style,
            method: c.method.as_str(),
            user_agent: ua.as_deref(),
            accept_language: None,
            referer: referer.as_deref(),
            target_origin: &target_origin,
            cookie,
            content_type,
            content_length: body.as_ref().map(Vec::len),
            custom: &custom,
        },
    )?;
    rb = rb.headers(headers);
    if let Some(b) = body {
        rb = rb.body(b);
    }

    let t0 = Instant::now();
    let resp = rb.send().await.map_err(err)?;
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let final_url = resp.uri().to_string();
    let version = format!("{:?}", resp.version());

    // Stream the body with a hard cap so a huge download cannot exhaust RAM.
    use futures_util::StreamExt;
    let mut body: Vec<u8> =
        Vec::with_capacity(resp.content_length().unwrap_or(0).min(1 << 20) as usize);
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(err)?;
        if body.len() + chunk.len() > req.max_body {
            return Err(Error::Request(format!(
                "response body exceeds the {} byte limit",
                req.max_body
            )));
        }
        body.extend_from_slice(&chunk);
    }

    // A blocked proxy is a ban signal for the Proxy Timeline.
    if let Some(s) = &req.session {
        if status == 403 || status == 429 {
            s.banned_because(format!("HTTP {status}"));
        }
    }

    let shown_proxy = proxy_url
        .as_deref()
        .and_then(|p| gc_proxy::Upstream::parse(p).ok())
        .map(|u| u.without_auth());
    Ok(Response::new(
        status,
        headers,
        final_url,
        version,
        t0.elapsed(),
        shown_proxy,
        body,
    ))
}
