//! Python: `botasaurus/links.py` — `Links`, `Filters`, `Extractors` (fluent URL pipelines).
//!
//! ```
//! use gc_utils::links::{Extractors, Filters, Links};
//! let urls = Links::new(["https://a.com/blog/post-1", "https://a.com/shop/x", "https://a.com/blog/post-2"])
//!     .filter([Filters::first_segment_equals("blog")])
//!     .extract([Extractors::extract_last_segment()])
//!     .sort()
//!     .get();
//! assert_eq!(urls, vec![Some("post-1".to_string()), Some("post-2".to_string())]);
//! ```

use crate::bt;
use crate::cl::urlparse;
use crate::Result;
use serde_json::Value;
use std::sync::Arc;

/// `value: Union[str, List[str]]` of the Python filters.
#[derive(Debug, Clone, PartialEq)]
pub enum Seg {
    One(String),
    Many(Vec<String>),
}
impl Seg {
    fn contains(&self, s: &str) -> bool {
        match self {
            Seg::One(v) => v == s,
            Seg::Many(vs) => vs.iter().any(|v| v == s),
        }
    }
}
impl From<&str> for Seg {
    fn from(s: &str) -> Self {
        Seg::One(s.into())
    }
}
impl From<String> for Seg {
    fn from(s: String) -> Self {
        Seg::One(s)
    }
}
impl<const N: usize> From<[&str; N]> for Seg {
    fn from(v: [&str; N]) -> Self {
        Seg::Many(v.iter().map(|s| s.to_string()).collect())
    }
}
impl From<Vec<&str>> for Seg {
    fn from(v: Vec<&str>) -> Self {
        Seg::Many(v.into_iter().map(String::from).collect())
    }
}

fn segments(url: &str) -> Vec<String> {
    let path = urlparse(url).2;
    let path = path.trim_matches('/');
    if path.is_empty() {
        vec![]
    } else {
        path.split('/').map(String::from).collect()
    }
}

/// Python: `extract_link_upto_nth_segment(n, url)`.
pub fn extract_link_upto_nth_segment(n: usize, url: &str) -> String {
    let (scheme, netloc, path) = urlparse(url);
    let segs: Vec<&str> = path.trim_matches('/').split('/').take(n).collect();
    let mut new_path = segs.join("/");
    if new_path.is_empty() {
        new_path = "/".into();
    }
    if path.ends_with('/') {
        new_path = format!("{}/", new_path.trim_end_matches('/'));
    }
    // urlunparse((scheme, netloc, new_path, "", "", ""))
    const USES_NETLOC: &[&str] = &[
        "", "ftp", "http", "gopher", "nntp", "telnet", "imap", "wais", "file", "mms", "https",
        "shttp", "snews", "prospero", "rtsp", "rtspu", "rsync", "svn", "svn+ssh", "sftp", "nfs",
        "git", "git+ssh", "ws", "wss",
    ];
    let mut out = new_path;
    if !netloc.is_empty()
        || (!scheme.is_empty() && USES_NETLOC.contains(&scheme.as_str()) && !out.starts_with("//"))
    {
        if !out.is_empty() && !out.starts_with('/') {
            out.insert(0, '/');
        }
        out = format!("//{netloc}{out}");
    }
    if !scheme.is_empty() {
        out = format!("{scheme}:{out}");
    }
    out
}

/// A URL predicate. Python: the `{"function_name", "arguments", "function"}` dicts of `Filters`.
#[derive(Clone)]
pub struct Filter {
    pub name: &'static str,
    f: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}
impl Filter {
    fn new(name: &'static str, f: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        Filter {
            name,
            f: Arc::new(f),
        }
    }
    pub fn apply(&self, url: &str) -> bool {
        (self.f)(url)
    }
}

type ExtractFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// A URL transformation (may produce `None`, like Python).
#[derive(Clone)]
pub struct Extractor {
    pub name: &'static str,
    f: ExtractFn,
}
impl Extractor {
    fn new(name: &'static str, f: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self {
        Extractor {
            name,
            f: Arc::new(f),
        }
    }
    pub fn apply(&self, url: &str) -> Option<String> {
        (self.f)(url)
    }
}

/// Python: `Filters`.
pub struct Filters;

impl Filters {
    pub fn has_exactly_n_segments(n: usize) -> Filter {
        Filter::new("has_exactly_n_segments", move |u| segments(u).len() == n)
    }
    pub fn has_exactly_1_segment() -> Filter {
        Self::has_exactly_n_segments(1)
    }
    pub fn has_exactly_2_segments() -> Filter {
        Self::has_exactly_n_segments(2)
    }
    pub fn has_exactly_3_segments() -> Filter {
        Self::has_exactly_n_segments(3)
    }
    pub fn has_at_least_n_segments(n: usize) -> Filter {
        Filter::new("has_at_least_n_segments", move |u| segments(u).len() >= n)
    }
    pub fn has_at_least_1_segment() -> Filter {
        Self::has_at_least_n_segments(1)
    }
    pub fn has_at_least_2_segments() -> Filter {
        Self::has_at_least_n_segments(2)
    }
    pub fn has_at_least_3_segments() -> Filter {
        Self::has_at_least_n_segments(3)
    }
    pub fn has_at_most_n_segments(n: usize) -> Filter {
        Filter::new("has_at_most_n_segments", move |u| segments(u).len() <= n)
    }
    pub fn has_at_most_1_segment() -> Filter {
        Self::has_at_most_n_segments(1)
    }
    pub fn has_at_most_2_segments() -> Filter {
        Self::has_at_most_n_segments(2)
    }
    pub fn has_at_most_3_segments() -> Filter {
        Self::has_at_most_n_segments(3)
    }
    pub fn nth_segment_equals(n: usize, value: impl Into<Seg>) -> Filter {
        let v = value.into();
        Filter::new("nth_segment_equals", move |u| {
            segments(u).get(n).is_some_and(|s| v.contains(s))
        })
    }
    pub fn first_segment_equals(value: impl Into<Seg>) -> Filter {
        Self::nth_segment_equals(0, value)
    }
    pub fn second_segment_equals(value: impl Into<Seg>) -> Filter {
        Self::nth_segment_equals(1, value)
    }
    pub fn third_segment_equals(value: impl Into<Seg>) -> Filter {
        Self::nth_segment_equals(2, value)
    }
    pub fn last_segment_equals(value: impl Into<Seg>) -> Filter {
        let v = value.into();
        // Python quirk kept: `segments[-1] == value` — a list never equals a string, so lists are always `False`
        // here (unlike `last_segment_not_equals`, which does handle lists).
        Filter::new("last_segment_equals", move |u| match &v {
            Seg::One(one) => segments(u).last().is_some_and(|s| s == one),
            Seg::Many(_) => false,
        })
    }
    pub fn nth_segment_not_equals(n: usize, value: impl Into<Seg>) -> Filter {
        let v = value.into();
        Filter::new("nth_segment_not_equals", move |u| {
            segments(u).get(n).is_none_or(|s| !v.contains(s))
        })
    }
    pub fn first_segment_not_equals(value: impl Into<Seg>) -> Filter {
        Self::nth_segment_not_equals(0, value)
    }
    pub fn second_segment_not_equals(value: impl Into<Seg>) -> Filter {
        Self::nth_segment_not_equals(1, value)
    }
    pub fn third_segment_not_equals(value: impl Into<Seg>) -> Filter {
        Self::nth_segment_not_equals(2, value)
    }
    pub fn last_segment_not_equals(value: impl Into<Seg>) -> Filter {
        let v = value.into();
        Filter::new("last_segment_not_equals", move |u| {
            segments(u).last().is_none_or(|s| !v.contains(s))
        })
    }
    pub fn any_segment_equals(value: impl Into<Seg>) -> Filter {
        let v = value.into();
        Filter::new("any_segment_equals", move |u| {
            segments(u).iter().any(|s| v.contains(s))
        })
    }
    pub fn domain_equals(domain: impl Into<Seg>) -> Filter {
        let d = domain.into();
        Filter::new("domain_equals", move |u| d.contains(&urlparse(u).1))
    }
    pub fn domain_not_equals(domain: impl Into<Seg>) -> Filter {
        let d = domain.into();
        Filter::new("domain_not_equals", move |u| !d.contains(&urlparse(u).1))
    }
}

/// Python: `Extractors`.
pub struct Extractors;

impl Extractors {
    pub fn extract_nth_segment(n: usize) -> Extractor {
        Extractor::new("extract_nth_segment", move |u| segments(u).get(n).cloned())
    }
    pub fn extract_first_segment() -> Extractor {
        Self::extract_nth_segment(0)
    }
    pub fn extract_second_segment() -> Extractor {
        Self::extract_nth_segment(1)
    }
    pub fn extract_third_segment() -> Extractor {
        Self::extract_nth_segment(2)
    }
    pub fn extract_last_segment() -> Extractor {
        Extractor::new("extract_last_segment", |u| segments(u).last().cloned())
    }
    pub fn extract_link_upto_nth_segment(n: usize) -> Extractor {
        Extractor::new("extract_link_upto_nth_segment", move |u| {
            Some(extract_link_upto_nth_segment(n, u))
        })
    }
    pub fn extract_link_upto_first_segment() -> Extractor {
        Self::extract_link_upto_nth_segment(1)
    }
    pub fn extract_link_upto_second_segment() -> Extractor {
        Self::extract_link_upto_nth_segment(2)
    }
    pub fn extract_link_upto_third_segment() -> Extractor {
        Self::extract_link_upto_nth_segment(3)
    }
}

/// The shared state of `Links` and `Sitemap` (Python `_Base`): filters, extractors, sort / randomize.
#[derive(Clone, Default)]
pub struct Pipeline {
    pub filters: Vec<Filter>,
    pub extractors: Vec<Extractor>,
    pub sort_links: bool,
    pub randomize_links: bool,
}

impl Pipeline {
    /// Python: `apply_filters_maps_sorts_randomize` — filter, map each URL through every extractor in turn,
    /// de-duplicate keeping first occurrences, then sort or shuffle. A `None` produced by an extractor
    /// stays `None` (Python lets it flow on and usually fails in the next step).
    pub fn apply(&self, urls: &[String]) -> Vec<Option<String>> {
        let mut out: Vec<Option<String>> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for url in urls
            .iter()
            .filter(|u| self.filters.iter().all(|f| f.apply(u)))
        {
            let mut cur = Some(url.clone());
            for e in &self.extractors {
                cur = cur.and_then(|c| e.apply(&c));
            }
            if seen.insert(cur.clone()) {
                out.push(cur);
            }
        }
        if self.sort_links {
            out.sort();
        } else if self.randomize_links {
            use rand::seq::SliceRandom;
            out.shuffle(&mut rand::rng());
        }
        out
    }
}

macro_rules! base_methods {
    () => {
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
        /// Python: `.sort()` (clears `randomize`).
        pub fn sort(mut self) -> Self {
            self.pipeline.sort_links = true;
            self.pipeline.randomize_links = false;
            self
        }
        /// Python: `.randomize()` (clears `sort`).
        pub fn randomize(mut self) -> Self {
            self.pipeline.randomize_links = true;
            self.pipeline.sort_links = false;
            self
        }
    };
}

/// Python: `Links(urls)`.
pub struct Links {
    urls: Vec<String>,
    pub pipeline: Pipeline,
}

impl Links {
    pub fn new<S: Into<String>>(urls: impl IntoIterator<Item = S>) -> Self {
        Links {
            urls: urls.into_iter().map(Into::into).collect(),
            pipeline: Pipeline::default(),
        }
    }
    base_methods!();

    /// Python: `.get()`.
    pub fn get(&self) -> Vec<Option<String>> {
        self.pipeline.apply(&self.urls)
    }

    /// Python: `.write(filename)` — JSON file under `output/`.
    pub fn write(&self, filename: &str) -> Result<String> {
        bt::write_json(
            &Value::Array(
                self.get()
                    .into_iter()
                    .map(|u| u.map_or(Value::Null, Value::String))
                    .collect(),
            ),
            filename,
            true,
        )
    }
}
