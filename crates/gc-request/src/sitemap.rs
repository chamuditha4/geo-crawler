//! Python: `botasaurus/sitemap.py` + `sitemap_parser_utils.py` — `Sitemap`.
//!
//! `robots.txt` discovery, nested sitemap indexes, gzip sitemaps, parallel fetching, and the same cache
//! layout as Python (`cache/sitemap/<md5>.json`; failures are never cached).

use crate::Request;
use flate2::read::GzDecoder;
use gc_utils::cl::{self, join_link};
use gc_utils::links::{extract_link_upto_nth_segment, Extractor, Filter, Pipeline};
use gc_utils::{bt, Error, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::future::Future;
use std::io::Read;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

// ---------------------------------------------------------------------------------------------
// Pure helpers (golden-tested against the real `sitemap_parser_utils.py`)
// ---------------------------------------------------------------------------------------------

/// Python: `fix_bad_sitemap_response(s)` — drop junk before the first `<`.
pub fn fix_bad_sitemap_response(s: &str) -> &str {
    match s.find('<') {
        Some(i) => &s[i..],
        None => s,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Container {
    Url,
    Sitemap,
}

/// Parse `<url><loc>` and `<sitemap><loc>` entries (first `loc` inside each entry, exact tag name `loc`).
/// Python: `split_into_links_and_sitemaps` / `extract_sitemaps` (BeautifulSoup `lxml-xml`).
pub fn split_into_links_and_sitemaps(content: &str) -> (Vec<String>, Vec<String>) {
    let mut reader = Reader::from_str(content);
    // lxml recovers from broken markup; do the same: tolerate mismatched end tags, stop at hard errors.
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    let (mut links, mut sitemaps) = (Vec::new(), Vec::new());
    let mut container: Option<Container> = None;
    let mut loc_done = false;
    let mut in_loc = false;
    let mut text = String::new();
    let finish =
        |c: Container, t: &str, links: &mut Vec<String>, sitemaps: &mut Vec<String>| match c {
            Container::Url => links.push(t.trim().to_string()),
            Container::Sitemap => sitemaps.push(t.trim().to_string()),
        };
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.name();
                match name.as_ref() {
                    "url" => {
                        container = Some(Container::Url);
                        loc_done = false;
                    }
                    "sitemap" => {
                        container = Some(Container::Sitemap);
                        loc_done = false;
                    }
                    "loc" if container.is_some() && !loc_done => {
                        in_loc = true;
                        text.clear();
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                if let (true, false, Some(c)) = (e.name().as_ref() == "loc", loc_done, container) {
                    loc_done = true;
                    finish(c, "", &mut links, &mut sitemaps);
                }
            }
            Ok(Event::Text(t)) if in_loc => {
                // entities arrive as separate `GeneralRef` events, so the text itself is already plain
                text.push_str(&t.into_inner());
            }
            Ok(Event::CData(c)) if in_loc => {
                text.push_str(&c.into_inner());
            }
            Ok(Event::GeneralRef(r)) if in_loc => {
                // `&amp;` etc. arrive as separate events in recent quick-xml versions
                let name = r.into_inner().into_owned();
                match quick_xml::escape::unescape(&format!("&{name};")) {
                    Ok(c) => text.push_str(&c),
                    Err(_) => text.push_str(&format!("&{name};")),
                }
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                "loc" if in_loc => {
                    in_loc = false;
                    loc_done = true;
                    if let Some(c) = container {
                        finish(c, &text, &mut links, &mut sitemaps);
                    }
                }
                "url" | "sitemap" => container = None,
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    (links, sitemaps)
}

/// Python: `extract_sitemaps(content)`.
pub fn extract_sitemaps(content: &str) -> Vec<String> {
    split_into_links_and_sitemaps(content).1
}

fn hostname(netloc: &str) -> Option<String> {
    let host = netloc.rsplit('@').next().unwrap_or("");
    let host = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Python: `clean_url(base_url, url)` — `None` stands for Python's `False`.
pub fn clean_url(base_url: &str, url: &str) -> Option<String> {
    if url.is_empty() {
        println!("URL is empty");
        return None;
    }
    let (scheme, netloc, _) = urlparse_public(url);
    if scheme.is_empty()
        || !matches!(scheme.as_str(), "http" | "https")
        || hostname(&netloc).is_none()
    {
        return Some(join_link(base_url, Some(url), &[]));
    }
    Some(url.to_string())
}

fn urlparse_public(u: &str) -> (String, String, String) {
    // `cl::extract_domain_from_link` gives the netloc; the scheme is whatever precedes the first ':' when valid.
    let netloc = cl::extract_domain_from_link(u);
    let scheme = match u.find(':') {
        Some(i)
            if i > 0
                && u[..i]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic())
                && u[..i]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
                && (u[i + 1..].is_empty() || u[i + 1..].chars().any(|c| !c.is_ascii_digit())) =>
        {
            u[..i].to_ascii_lowercase()
        }
        _ => String::new(),
    };
    (scheme, netloc, cl::extract_path_from_link(u))
}

/// Python: `parse_sitemaps_from_robots_txt(base_url, content)` — ordered, de-duplicated.
pub fn parse_sitemaps_from_robots_txt(base_url: &str, robots_txt: &str) -> Vec<String> {
    let re = Regex::new(r"(?i)^sitemap:\s*(.+?)$").expect("valid regex");
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in robots_txt.lines() {
        let line = line.trim();
        if let Some(c) = re.captures(line) {
            let u = &c[1];
            match clean_url(base_url, u) {
                Some(cleaned) => {
                    if seen.insert(cleaned.clone()) {
                        out.push(cleaned);
                    }
                }
                None => println!("Sitemap URL '{u}' is not a valid URL, skipping"),
            }
        }
    }
    out
}

/// Python: `is_empty_path(url)`.
pub fn is_empty_path(url: &str) -> bool {
    cl::extract_path_from_link(url).trim_matches('/').is_empty()
}

/// Python: `clean_robots_txt_url(url)`.
pub fn clean_robots_txt_url(url: &str) -> String {
    extract_link_upto_nth_segment(0, url) + "robots.txt"
}

/// Python: `clean_sitemap_url(url)`.
pub fn clean_sitemap_url(url: &str) -> String {
    extract_link_upto_nth_segment(0, url) + "sitemap.xml"
}

/// Python: `gunzip(data)` — gzip -> text (`utf-8-sig`, invalid bytes replaced).
pub fn gunzip(data: &[u8]) -> Result<String> {
    if data.is_empty() {
        return Err(Error::Value(
            "response data is empty. Gzipped data cannot be an empty byte string.".into(),
        ));
    }
    let mut out = Vec::new();
    GzDecoder::new(data).read_to_end(&mut out).map_err(|e| {
        Error::Value(format!(
            "Decompression failed. Error during gunzipping: {e}"
        ))
    })?;
    let text = String::from_utf8_lossy(&out).into_owned();
    Ok(text
        .strip_prefix('\u{feff}')
        .map(String::from)
        .unwrap_or(text))
}

fn is_gzip(url: &str, content_type: &str) -> bool {
    let path = cl::extract_path_from_link(url);
    let decoded = url::form_urlencoded::parse(path.as_bytes())
        .map(|(k, v)| {
            if v.is_empty() {
                k.into_owned()
            } else {
                format!("{k}={v}")
            }
        })
        .collect::<String>();
    decoded.to_lowercase().ends_with(".gz")
        || path.to_lowercase().ends_with(".gz")
        || content_type.to_lowercase().contains("gzip")
}

/// Python: `fix_gzip_response(url, response)` — body as text, gunzipping `.gz` / gzip content types.
/// `Ok(None)` for a 404 (with Python's message); other HTTP errors are errors.
pub fn fix_gzip_response(url: &str, r: &crate::Response) -> Result<Option<String>> {
    if r.status_code == 404 {
        if url.ends_with("robots.txt") {
            println!("robots.txt not found (404) at the following URL: {}", r.url);
        } else {
            println!("Sitemap not found (404) at the following URL: {}", r.url);
        }
        return Ok(None);
    }
    r.raise_for_status()?;
    let body = r.content();
    // Be robust where Python is not: gzip magic wins over headers (the HTTP layer may already have inflated a
    // `Content-Encoding: gzip` body whose content type still says gzip).
    let magic = body.starts_with(&[0x1f, 0x8b]);
    if magic
        && (is_gzip(url, r.header("content-type").unwrap_or(""))
            || r.header("content-encoding").is_none())
    {
        return gunzip(body).map(Some);
    }
    Ok(Some(r.text()))
}

// ---------------------------------------------------------------------------------------------
// Crawling
// ---------------------------------------------------------------------------------------------

/// Python: the options of `Sitemap(urls, cache=True, proxy=None, parallel=40)`.
#[derive(Debug, Clone)]
pub struct SitemapOptions {
    pub cache: bool,
    pub proxy: Option<String>,
    pub parallel: usize,
}

impl Default for SitemapOptions {
    fn default() -> Self {
        Self {
            cache: true,
            proxy: None,
            parallel: 40,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Links,
    Sitemaps,
}

struct Ctx {
    opts: SitemapOptions,
    visited: Mutex<HashSet<String>>,
    net: Semaphore,
    mode: Mode,
}

type Crawl = Pin<Box<dyn Future<Output = Result<(Vec<String>, bool)>> + Send>>;

/// Python: `fetch_content` — GET (60 s), one retry, `None` on failure.
async fn fetch_content(ctx: &Ctx, url: &str) -> Option<String> {
    let _permit = ctx.net.acquire().await.ok()?;
    let attempt = || async {
        let req = Request::with(ctx.opts.proxy.clone(), None);
        let r = req.get(url).timeout(60.0).send().await?;
        fix_gzip_response(url, &r)
    };
    match attempt().await {
        Ok(c) => c,
        Err(e) => {
            println!("failed for {url} due to {e}. Retrying");
            match attempt().await {
                Ok(c) => {
                    if c.is_some() {
                        println!("succeeded for {url}");
                    }
                    c
                }
                Err(e) => {
                    println!("skipping {url} as it failed after retry");
                    eprintln!("{e:?}");
                    None
                }
            }
        }
    }
}

async fn cached(ctx: &Ctx, key: &Value) -> Option<Vec<String>> {
    if !ctx.opts.cache {
        return None;
    }
    let v = gc_core_cache::get(key).await?;
    serde_json::from_value(v).ok()
}

/// Thin wrapper so this module reads like Python's `Cache` use without depending on `gc-core`
/// (gc-core depends on gc-request, not the other way around): same folder layout, same md5 keys.
mod gc_core_cache {
    use gc_utils::py_json_dumps;
    use md5::{Digest, Md5};
    use serde_json::Value;
    use std::path::PathBuf;

    const FN: &str = "sitemap";

    fn dir() -> String {
        super::CACHE_DIR
            .read()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "cache/".into())
    }
    fn path(key: &Value) -> PathBuf {
        let h: String = Md5::digest(py_json_dumps(key).as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        PathBuf::from(format!("{}{}/", dir(), FN)).join(format!("{h}.json"))
    }
    pub async fn get(key: &Value) -> Option<Value> {
        let p = path(key);
        let bytes = tokio::fs::read(&p).await.ok()?;
        match serde_json::from_slice(&bytes) {
            Ok(v) => Some(v),
            Err(_) => {
                let _ = tokio::fs::remove_file(&p).await;
                None
            }
        }
    }
    pub async fn put(key: &Value, v: &Value) {
        let p = path(key);
        if let Some(d) = p.parent() {
            let _ = tokio::fs::create_dir_all(d).await;
        }
        let tmp = p.with_extension("tmp");
        if tokio::fs::write(&tmp, py_json_dumps(v)).await.is_ok() {
            let _ = tokio::fs::rename(&tmp, &p).await;
        }
    }
    pub async fn delete(key: &Value) {
        let _ = tokio::fs::remove_file(path(key)).await;
    }
}

static CACHE_DIR: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// Use the same cache directory as `gc_core::Cache::set_cache_directory` (call both, or neither).
pub fn set_cache_directory(folder: &str) {
    *CACHE_DIR.write().unwrap() = Some(format!("{}/", folder.trim_end_matches('/')));
}

/// Crawl one sitemap URL. Returns `(urls, dont_cache)`; `dont_cache` propagates up when any fetch failed so a
/// partial result is never cached (Python: `DontCache`).
fn crawl(ctx: Arc<Ctx>, key: Value, url: String) -> Crawl {
    Box::pin(async move {
        if let Some(hit) = cached(&ctx, &key).await {
            return Ok((hit, false));
        }
        if !ctx.visited.lock().unwrap().insert(url.clone()) {
            // Python returns `[]` here *and caches it*, which overwrites a good entry when a sitemap is
            // referenced twice. We return `[]` without touching the cache.
            return Ok((vec![], true));
        }
        let Some(content) = fetch_content(&ctx, &url)
            .await
            .map(|c| fix_bad_sitemap_response(&c).to_string())
            .filter(|c| !c.is_empty())
        else {
            if ctx.opts.cache {
                gc_core_cache::delete(&key).await;
            }
            return Ok((vec![], true));
        };
        let (mut links, locs) = split_into_links_and_sitemaps(&content);
        let mut out = match ctx.mode {
            Mode::Links => std::mem::take(&mut links),
            Mode::Sitemaps => vec![url.clone()],
        };
        let sitemaps = if ctx.mode == Mode::Sitemaps {
            extract_sitemaps(&content)
        } else {
            locs
        };
        let mut dont_cache = false;
        let limit = ctx.opts.parallel.max(1).min(sitemaps.len().max(1));
        let c2 = ctx.clone();
        let mode = ctx.mode;
        let children = gc_core_par(sitemaps, limit, move |loc| {
            let c = c2.clone();
            let key = if mode == Mode::Sitemaps {
                json!({"url": loc, "type": "sitemap"})
            } else {
                json!(loc)
            };
            async move { crawl(c, key, loc).await }
        })
        .await?;
        for (child, dc) in children {
            out.extend(child);
            dont_cache |= dc;
        }
        if !dont_cache && ctx.opts.cache {
            gc_core_cache::put(&key, &json!(out)).await;
        }
        Ok((out, dont_cache))
    })
}

/// Order-preserving bounded parallel map (same idea as `gc_core::par::bounded_map`, kept local to avoid a cycle).
async fn gc_core_par<T, R, F, Fut>(items: Vec<T>, limit: usize, f: F) -> Result<Vec<R>>
where
    T: Send + 'static,
    R: Send + 'static,
    F: Fn(T) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<R>> + Send + 'static,
{
    let sem = Arc::new(Semaphore::new(limit));
    let f = Arc::new(f);
    let mut set = tokio::task::JoinSet::new();
    let n = items.len();
    for (i, item) in items.into_iter().enumerate() {
        let (sem, f) = (sem.clone(), f.clone());
        let permit = sem.acquire_owned().await.expect("semaphore open");
        set.spawn(async move {
            let r = f(item).await;
            drop(permit);
            (i, r)
        });
    }
    let mut out: Vec<Option<R>> = (0..n).map(|_| None).collect();
    while let Some(j) = set.join_next().await {
        let (i, r) = j.map_err(|e| Error::Runtime(e.to_string()))?;
        out[i] = Some(r?);
    }
    Ok(out.into_iter().map(|o| o.expect("filled")).collect())
}

/// Python: `Sitemap(urls, cache=True, proxy=None, parallel=40)`.
///
/// ```no_run
/// # use gc_request::sitemap::Sitemap;
/// # use gc_utils::links::Filters;
/// # async fn demo() -> gc_utils::Result<()> {
/// let urls = Sitemap::new(["https://example.com"]).await?
///     .filter([Filters::first_segment_equals("blog")])
///     .links().await?;
/// # Ok(()) }
/// ```
pub struct Sitemap {
    opts: SitemapOptions,
    urls: Vec<String>,
    pipeline: Pipeline,
}

impl Sitemap {
    /// Discovers the sitemaps from each site's `robots.txt` (Python does this in `__init__`).
    pub async fn new<S: Into<String>>(urls: impl IntoIterator<Item = S>) -> Result<Self> {
        Self::with_options(urls, SitemapOptions::default()).await
    }

    pub async fn with_options<S: Into<String>>(
        urls: impl IntoIterator<Item = S>,
        opts: SitemapOptions,
    ) -> Result<Self> {
        let input: Vec<String> = urls.into_iter().map(Into::into).collect();
        let ctx = Arc::new(Ctx {
            opts: opts.clone(),
            visited: Mutex::new(HashSet::new()),
            net: Semaphore::new(opts.parallel.max(1)),
            mode: Mode::Links,
        });
        let mut found = Vec::new();
        for url in input {
            if is_empty_path(&url) {
                found.extend(sitemaps_from_robots(&ctx, &clean_robots_txt_url(&url)).await?);
            } else {
                found.push(url);
            }
        }
        Ok(Sitemap {
            opts,
            urls: found,
            pipeline: Pipeline::default(),
        })
    }

    /// The sitemap URLs this object will crawl.
    pub fn sitemap_urls(&self) -> &[String] {
        &self.urls
    }

    /// Python: `.filter(*filters)`.
    pub fn filter(mut self, filters: impl IntoIterator<Item = Filter>) -> Self {
        self.pipeline.filters.extend(filters);
        self
    }
    /// Python: `.extract(*extractors)`.
    pub fn extract(mut self, extractors: impl IntoIterator<Item = Extractor>) -> Self {
        self.pipeline.extractors.extend(extractors);
        self
    }
    /// Python: `.sort()`.
    pub fn sort(mut self) -> Self {
        self.pipeline.sort_links = true;
        self.pipeline.randomize_links = false;
        self
    }
    /// Python: `.randomize()`.
    pub fn randomize(mut self) -> Self {
        self.pipeline.randomize_links = true;
        self.pipeline.sort_links = false;
        self
    }

    async fn run(&self, mode: Mode) -> Result<Vec<Option<String>>> {
        let ctx = Arc::new(Ctx {
            opts: self.opts.clone(),
            visited: Mutex::new(HashSet::new()),
            net: Semaphore::new(self.opts.parallel.max(1)),
            mode,
        });
        let limit = self.opts.parallel.max(1).min(self.urls.len().max(1));
        let c2 = ctx.clone();
        let results = gc_core_par(self.urls.clone(), limit, move |u| {
            let c = c2.clone();
            let key = if mode == Mode::Sitemaps {
                json!({"url": u, "type": "sitemap"})
            } else {
                json!(u)
            };
            async move { crawl(c, key, u).await }
        })
        .await?;
        let all: Vec<String> = results.into_iter().flat_map(|(urls, _)| urls).collect();
        Ok(self.pipeline.apply(&all))
    }

    /// Python: `.links()` — every page URL, through the filters / extractors / sort.
    pub async fn links(&self) -> Result<Vec<Option<String>>> {
        self.run(Mode::Links).await
    }

    /// Python: `.sitemaps()` — every (nested) sitemap URL.
    pub async fn sitemaps(&self) -> Result<Vec<Option<String>>> {
        self.run(Mode::Sitemaps).await
    }

    fn to_json(v: &[Option<String>]) -> Value {
        Value::Array(
            v.iter()
                .map(|u| u.clone().map_or(Value::Null, Value::String))
                .collect(),
        )
    }

    /// Python: `.write_links(filename)`.
    pub async fn write_links(&self, filename: &str) -> Result<Vec<Option<String>>> {
        let r = self.links().await?;
        bt::write_json(&Self::to_json(&r), filename, true)?;
        Ok(r)
    }

    /// Python: `.write_sitemaps(filename)`.
    pub async fn write_sitemaps(&self, filename: &str) -> Result<Vec<Option<String>>> {
        let r = self.sitemaps().await?;
        bt::write_json(&Self::to_json(&r), filename, true)?;
        Ok(r)
    }
}

/// Python: `get_sitemaps_from_robots` for one robots.txt URL.
async fn sitemaps_from_robots(ctx: &Arc<Ctx>, robots_url: &str) -> Result<Vec<String>> {
    let key = json!(robots_url);
    if let Some(hit) = cached(ctx, &key).await {
        return Ok(hit);
    }
    if !ctx.visited.lock().unwrap().insert(robots_url.to_string()) {
        return Ok(vec![]);
    }
    let Some(content) = fetch_content(ctx, robots_url)
        .await
        .filter(|c| !c.is_empty())
    else {
        if ctx.opts.cache {
            gc_core_cache::delete(&key).await;
        }
        return Ok(vec![]);
    };
    let found =
        parse_sitemaps_from_robots_txt(&extract_link_upto_nth_segment(0, robots_url), &content);
    let result = if found.is_empty() {
        let sm = clean_sitemap_url(robots_url);
        match fetch_content(ctx, &sm).await.filter(|c| !c.is_empty()) {
            Some(_) => vec![sm],
            None => vec![],
        }
    } else {
        found
    };
    if ctx.opts.cache {
        gc_core_cache::put(&key, &json!(result)).await;
    }
    Ok(result)
}
