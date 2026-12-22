//! `Sitemap` crawling against a local site: robots.txt discovery, indexes, gzip, 404s, cycles, cache.
use axum::extract::State;
use axum::http::{header, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use gc_request::sitemap::{set_cache_directory, Sitemap, SitemapOptions};
use gc_utils::links::{Extractors, Filters};
use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone)]
struct Site {
    base: String,
    hits: Arc<Mutex<HashMap<String, usize>>>,
    robots: Arc<Mutex<String>>,
}

fn gz(s: &str) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(s.as_bytes()).unwrap();
    e.finish().unwrap()
}

async fn serve(robots: &str) -> Site {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let site = Site {
        base: base.clone(),
        hits: Arc::default(),
        robots: Arc::new(Mutex::new(robots.replace("{base}", &base))),
    };
    async fn handler(State(s): State<Site>, uri: Uri) -> axum::response::Response {
        let path = uri.path().to_string();
        let n = {
            let mut h = s.hits.lock().unwrap();
            let c = h.entry(path.clone()).or_default();
            *c += 1;
            *c
        };
        let b = &s.base;
        let xml =
            |body: String| ([(header::CONTENT_TYPE, "application/xml")], body).into_response();
        match path.as_str() {
            "/robots.txt" => s.robots.lock().unwrap().clone().into_response(),
            "/index.xml" => xml(format!(
                r#"<?xml version="1.0"?><sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
                <sitemap><loc>{b}/s1.xml</loc></sitemap><sitemap><loc>{b}/s2.xml.gz</loc></sitemap>
                <sitemap><loc>{b}/missing.xml</loc></sitemap><sitemap><loc>{b}/loop.xml</loc></sitemap></sitemapindex>"#
            )),
            "/s1.xml" => xml(format!(
                "garbage before the xml <urlset><url><loc>{b}/blog/a</loc></url><url><loc>{b}/blog/b?x=1&amp;y=2</loc></url><url><loc><![CDATA[{b}/shop/c]]></loc></url></urlset>"
            )),
            "/s2.xml.gz" => ([(header::CONTENT_TYPE, "application/gzip")], gz(&format!("<urlset><url><loc>{b}/blog/d</loc></url><url><loc>{b}/about</loc></url></urlset>"))).into_response(),
            "/loop.xml" => xml(format!("<sitemapindex><sitemap><loc>{b}/index.xml</loc></sitemap></sitemapindex>")),
            "/extra.xml" => xml(format!("<urlset><url><loc>{b}/blog/e</loc></url></urlset>")),
            "/flaky.xml" if n == 1 => (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response(),
            "/flaky.xml" => xml(format!("<urlset><url><loc>{b}/blog/flaky</loc></url></urlset>")),
            "/sitemap.xml" => xml(format!("<urlset><url><loc>{b}/blog/fallback</loc></url></urlset>")),
            "/inflated.xml" => ([(header::CONTENT_TYPE, "application/xml"), (header::CONTENT_ENCODING, "gzip")], gz(&format!("<urlset><url><loc>{b}/blog/inflated</loc></url></urlset>"))).into_response(),
            _ => (StatusCode::NOT_FOUND, "nope").into_response(),
        }
    }
    let app = Router::new()
        .fallback(get(handler))
        .with_state(site.clone());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    site
}

fn hits(s: &Site, p: &str) -> usize {
    *s.hits.lock().unwrap().get(p).unwrap_or(&0)
}

fn strs(v: Vec<Option<String>>) -> Vec<String> {
    v.into_iter()
        .map(|x| x.expect("no None expected"))
        .collect()
}

#[tokio::test]
async fn discovers_sitemaps_from_robots_walks_the_index_and_returns_every_link_in_order() {
    let _g = LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    set_cache_directory(&format!("{}/cache", dir.path().display()));
    let site = serve("User-agent: *\nSitemap: {base}/index.xml\nSitemap: /extra.xml\nSitemap: {base}/index.xml\n").await;
    let sm = Sitemap::with_options(
        [site.base.clone()],
        SitemapOptions {
            cache: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        sm.sitemap_urls(),
        [
            format!("{}/index.xml", site.base),
            format!("{}/extra.xml", site.base)
        ],
        "relative entry joined, duplicate dropped"
    );
    let b = &site.base;
    let links = strs(sm.links().await.unwrap());
    assert_eq!(
        links,
        [format!("{b}/blog/a"), format!("{b}/blog/b?x=1&y=2"), format!("{b}/shop/c"), format!("{b}/blog/d"), format!("{b}/about"), format!("{b}/blog/e")],
        "document order; entities decoded; CDATA read; gzip inflated; 404 and the index cycle contribute nothing"
    );
    assert_eq!(
        hits(&site, "/index.xml"),
        1,
        "the cycle back to the index must not refetch it"
    );
    let sitemaps = strs(sm.sitemaps().await.unwrap());
    assert_eq!(
        sitemaps,
        [
            format!("{b}/index.xml"),
            format!("{b}/s1.xml"),
            format!("{b}/s2.xml.gz"),
            format!("{b}/loop.xml"),
            format!("{b}/extra.xml")
        ],
        "missing.xml is not a sitemap"
    );
}

#[tokio::test]
async fn filters_extractors_sort_and_dedupe_apply_to_the_crawl() {
    let _g = LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    set_cache_directory(&format!("{}/cache", dir.path().display()));
    let site = serve("Sitemap: {base}/index.xml\nSitemap: /extra.xml\n").await;
    let sm = Sitemap::with_options(
        [site.base.clone()],
        SitemapOptions {
            cache: false,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .filter([Filters::first_segment_equals("blog")])
    .extract([Extractors::extract_last_segment()])
    .sort();
    // /blog/a, /blog/b?x=1&y=2, /blog/d, /blog/e  ->  last segment, de-duplicated, sorted
    assert_eq!(strs(sm.links().await.unwrap()), ["a", "b", "d", "e"]);
}

#[tokio::test]
async fn cache_skips_known_sitemaps_but_never_stores_failures() {
    let _g = LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    set_cache_directory(&format!("{}/cache", dir.path().display()));
    let site = serve("Sitemap: {base}/index.xml\n").await;
    let sm = Sitemap::new([site.base.clone()]).await.unwrap(); // cache = true
    let first = sm.links().await.unwrap();
    assert!(
        dir.path().join("cache/sitemap").is_dir(),
        "same cache folder as Python"
    );
    let (s1, s2, miss, idx) = (
        hits(&site, "/s1.xml"),
        hits(&site, "/s2.xml.gz"),
        hits(&site, "/missing.xml"),
        hits(&site, "/index.xml"),
    );
    assert_eq!((s1, s2), (1, 1));
    let second = sm.links().await.unwrap();
    assert_eq!(first, second, "cached run returns the same links");
    assert_eq!(
        (hits(&site, "/s1.xml"), hits(&site, "/s2.xml.gz")),
        (1, 1),
        "good sitemaps come from the cache: no request"
    );
    assert!(
        hits(&site, "/missing.xml") > miss,
        "a failing sitemap is retried, never cached"
    );
    assert!(
        hits(&site, "/index.xml") > idx,
        "so the index that contains it is not cached either"
    );
    // robots.txt discovery itself is cached too (key = the robots.txt URL, like Python)
    assert_eq!(hits(&site, "/robots.txt"), 1);
}

#[tokio::test]
async fn fallbacks_retry_and_transport_gzip() {
    let _g = LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    set_cache_directory(&format!("{}/cache", dir.path().display()));
    // no Sitemap: lines -> try /sitemap.xml
    let site = serve("User-agent: *\nDisallow: /private\n").await;
    let sm = Sitemap::with_options(
        [site.base.clone()],
        SitemapOptions {
            cache: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(sm.sitemap_urls(), [format!("{}/sitemap.xml", site.base)]);
    assert_eq!(
        strs(sm.links().await.unwrap()),
        [format!("{}/blog/fallback", site.base)]
    );

    // a URL with a path is used as is; a 500 is retried once
    let site2 = serve("").await;
    let flaky = Sitemap::with_options(
        [format!("{}/flaky.xml", site2.base)],
        SitemapOptions {
            cache: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        strs(flaky.links().await.unwrap()),
        [format!("{}/blog/flaky", site2.base)]
    );
    assert_eq!(hits(&site2, "/flaky.xml"), 2);

    // Content-Encoding: gzip is inflated by the HTTP layer and must not be gunzipped twice
    let inflated = Sitemap::with_options(
        [format!("{}/inflated.xml", site2.base)],
        SitemapOptions {
            cache: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        strs(inflated.links().await.unwrap()),
        [format!("{}/blog/inflated", site2.base)]
    );

    // nothing there at all
    let empty = serve("User-agent: *\n").await;
    *empty.robots.lock().unwrap() = String::new();
    let none = Sitemap::with_options(
        [format!("{}/nothing.xml", empty.base)],
        SitemapOptions {
            cache: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(none.links().await.unwrap().is_empty());
}
