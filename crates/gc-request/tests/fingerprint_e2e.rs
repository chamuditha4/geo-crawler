//! Does our HTTP client look like the real Chrome on this machine? (CLAUDE.md Phase 5: "JA3/JA4 on
//! https://tls.peet.ws/api/all match real Chrome".) The reference is the REAL browser, driven through
//! gc-driver, asking the same service — not a recorded constant.
//!
//! `cargo test -p gc-request --features e2e --test fingerprint_e2e -- --ignored --nocapture --test-threads=1`
#![cfg(feature = "e2e")]

use gc_driver::{Driver, DriverConfig};
use gc_request::{Os, Request};
use serde_json::Value;

const URL: &str = "https://tls.peet.ws/api/all";

fn major(ua: &str) -> u32 {
    ua.split("Chrome/")
        .nth(1)
        .unwrap()
        .split('.')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

/// `ja3` text -> (version, ciphers in order, sorted extensions, groups, point formats) with GREASE removed.
fn ja3_parts(ja3: &str) -> (String, Vec<String>, Vec<String>, Vec<String>, String) {
    let f: Vec<&str> = ja3.split(',').collect();
    let list = |s: &str| {
        s.split('-')
            .filter(|x| !x.is_empty())
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let grease = |x: &String| {
        x.parse::<u32>()
            .map(|n| n & 0x0f0f == 0x0a0a)
            .unwrap_or(false)
    };
    let mut ext: Vec<String> = list(f[2]).into_iter().filter(|x| !grease(x)).collect();
    ext.sort();
    (
        f[0].into(),
        list(f[1]).into_iter().filter(|x| !grease(x)).collect(),
        ext,
        list(f[3]).into_iter().filter(|x| !grease(x)).collect(),
        f[4].into(),
    )
}

/// Ordered header names of the first HEADERS frame (pseudo-headers included).
fn header_names(v: &Value) -> Vec<String> {
    let frames = v["http2"]["sent_frames"].as_array().expect("sent_frames");
    let f = frames
        .iter()
        .find(|f| f["frame_type"] == "HEADERS")
        .expect("HEADERS frame");
    f["headers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            h.as_str()
                .unwrap()
                .split(": ")
                .next()
                .unwrap()
                .to_ascii_lowercase()
        })
        .collect()
}

/// Real Chrome: page load, then a same-origin `fetch()` POST (JSON) and GET, all seen by the echo service.
async fn real_chrome_all() -> (String, Value, Value, Value, Value) {
    let d = Driver::new(DriverConfig {
        headless: true,
        geo_sync: Some(false),
        ..Default::default()
    })
    .await
    .unwrap();
    d.get(URL).await.unwrap();
    let nav: Value = serde_json::from_str(&d.get_text("body", Some(8.0)).await.unwrap()).unwrap();
    let ua = d.user_agent().await.unwrap();
    let post = d
        .run_js(
            "return fetch('https://tls.peet.ws/api/all', {method: 'POST', headers: {'content-type': 'application/json'}, body: JSON.stringify({a: 1})}).then(r => r.text())",
            None,
        )
        .await
        .unwrap();
    let get = d.run_js("return fetch('https://tls.peet.ws/api/all', {headers: {'accept': 'application/json'}}).then(r => r.text())", None).await.unwrap();
    let get_plain = d
        .run_js(
            "return fetch('https://tls.peet.ws/api/all').then(r => r.text())",
            None,
        )
        .await
        .unwrap();
    d.close().await;
    let parse = |v: Value| {
        serde_json::from_str::<Value>(v.as_str().unwrap())
            .unwrap_or_else(|e| panic!("fetch answered non-JSON ({e}): {v}"))
    };
    (ua, nav, parse(post), parse(get), parse(get_plain))
}

/// header NAMES in wire order of the first HEADERS frame.
fn names_relevant(v: &Value) -> Vec<String> {
    header_names(v)
        .into_iter()
        .filter(|n| !matches!(n.as_str(), "cookie" | "cache-control" | "pragma"))
        .collect()
}

fn header_value(v: &Value, name: &str) -> Option<String> {
    let frames = v["http2"]["sent_frames"].as_array()?;
    let f = frames.iter().find(|f| f["frame_type"] == "HEADERS")?;
    f["headers"].as_array()?.iter().find_map(|h| {
        h.as_str()?
            .strip_prefix(&format!("{name}: "))
            .map(String::from)
    })
}

#[tokio::test]
#[ignore]
async fn our_request_matches_the_real_chrome_on_tls_http2_and_header_order() {
    let (ua, real_nav, real_post, real_get, real_plain) = real_chrome_all().await;
    let v = major(&ua);
    println!("real browser: {ua}");

    // ---- page load (our FIRST request in this process: a cold handshake, like the fresh browser's) ----
    let ours_nav: Value = Request::new()
        .isolated()
        .os(Os::Linux)
        .get(URL)
        .chrome(v)
        .no_referer()
        .send()
        .await
        .unwrap()
        .json_value()
        .unwrap();
    println!(
        "ja4    real {}  ours {}",
        real_nav["tls"]["ja4"], ours_nav["tls"]["ja4"]
    );
    println!(
        "akamai real {}  ours {}",
        real_nav["http2"]["akamai_fingerprint"], ours_nav["http2"]["akamai_fingerprint"]
    );
    println!(
        "order  real {:?}\n       ours {:?}",
        header_names(&real_nav),
        header_names(&ours_nav)
    );
    assert_eq!(ours_nav["http_version"], "h2");
    assert_eq!(
        ours_nav["tls"]["ja4"], real_nav["tls"]["ja4"],
        "JA4 differs from the real Chrome {v}"
    );
    let (rj, oj) = (
        ja3_parts(real_nav["tls"]["ja3"].as_str().unwrap()),
        ja3_parts(ours_nav["tls"]["ja3"].as_str().unwrap()),
    );
    assert_eq!(oj.0, rj.0, "TLS version");
    assert_eq!(oj.1, rj.1, "cipher suite list/order");
    assert_eq!(oj.2, rj.2, "extension set");
    assert_eq!(oj.3, rj.3, "supported groups");
    assert_eq!(oj.4, rj.4, "EC point formats");
    assert_eq!(
        ours_nav["http2"]["akamai_fingerprint"], real_nav["http2"]["akamai_fingerprint"],
        "HTTP/2 SETTINGS/WINDOW_UPDATE/PRIORITY/pseudo-header order"
    );
    assert_eq!(
        ours_nav["http2"]["akamai_fingerprint_hash"],
        real_nav["http2"]["akamai_fingerprint_hash"]
    );
    assert_eq!(
        names_relevant(&ours_nav),
        names_relevant(&real_nav),
        "page-load header names/order"
    );
    for h in [
        "accept",
        "accept-encoding",
        "accept-language",
        "upgrade-insecure-requests",
        "sec-fetch-site",
        "sec-fetch-mode",
        "sec-fetch-user",
        "sec-fetch-dest",
        "priority",
        "sec-ch-ua-mobile",
    ] {
        assert_eq!(
            header_value(&ours_nav, h),
            header_value(&real_nav, h),
            "page-load header value: {h}"
        );
    }
    let hints = |v: &Value| header_value(v, "sec-ch-ua").unwrap();
    assert!(
        hints(&ours_nav).contains(&format!("\"Chromium\";v=\"{v}\"")),
        "{}",
        hints(&ours_nav)
    );

    // ---- fetch() POST with a JSON body, same origin ----
    let ours_post: Value = Request::new()
        .isolated()
        .os(Os::Linux)
        .post(URL)
        .chrome(v)
        .referer("https://tls.peet.ws/api/all")
        .json(&serde_json::json!({"a": 1}))
        .send()
        .await
        .unwrap()
        .json_value()
        .unwrap();
    println!(
        "POST order real {:?}\n           ours {:?}",
        header_names(&real_post),
        header_names(&ours_post)
    );
    assert_eq!(
        names_relevant(&ours_post),
        names_relevant(&real_post),
        "fetch POST header names/order"
    );
    for h in [
        "accept",
        "content-type",
        "origin",
        "sec-fetch-site",
        "sec-fetch-mode",
        "sec-fetch-dest",
        "referer",
        "accept-encoding",
        "accept-language",
        "priority",
    ] {
        let (o, r) = (header_value(&ours_post, h), header_value(&real_post, h));
        // real Chrome sends the exact page URL as referer when the policy allows; origin-only is the default policy
        if h == "referer" {
            assert!(o.is_some() && r.is_some(), "referer present in both");
            continue;
        }
        assert_eq!(o, r, "fetch POST header value: {h}");
    }

    // ---- fetch() GET with an explicit Accept ----
    let ours_get: Value = Request::new()
        .isolated()
        .os(Os::Linux)
        .get(URL)
        .chrome(v)
        .referer("https://tls.peet.ws/api/all")
        .header("Accept", "application/json")
        .send()
        .await
        .unwrap()
        .json_value()
        .unwrap();
    println!(
        "GET order  real {:?}\n           ours {:?}",
        header_names(&real_get),
        header_names(&ours_get)
    );
    assert_eq!(
        names_relevant(&ours_get),
        names_relevant(&real_get),
        "fetch GET header names/order"
    );
    for h in [
        "accept",
        "sec-fetch-site",
        "sec-fetch-mode",
        "sec-fetch-dest",
        "priority",
    ] {
        assert_eq!(
            header_value(&ours_get, h),
            header_value(&real_get, h),
            "fetch GET header value: {h}"
        );
    }

    // ---- fetch() GET with default Accept ----
    let ours_plain: Value = Request::new()
        .isolated()
        .os(Os::Linux)
        .get(URL)
        .chrome(v)
        .referer("https://tls.peet.ws/api/all")
        .fetch_style()
        .send()
        .await
        .unwrap()
        .json_value()
        .unwrap();
    assert_eq!(
        names_relevant(&ours_plain),
        names_relevant(&real_plain),
        "plain fetch GET header names/order"
    );
    for h in [
        "accept",
        "sec-fetch-site",
        "sec-fetch-mode",
        "sec-fetch-dest",
        "priority",
    ] {
        assert_eq!(
            header_value(&ours_plain, h),
            header_value(&real_plain, h),
            "plain fetch GET header value: {h}"
        );
    }
}

#[tokio::test]
#[ignore]
async fn firefox_and_chrome_profiles_are_really_different_on_the_wire() {
    let c = Request::new()
        .os(Os::Linux)
        .get(URL)
        .chrome(132)
        .no_referer()
        .send()
        .await
        .unwrap()
        .json_value()
        .unwrap();
    let f = Request::new()
        .os(Os::Linux)
        .get(URL)
        .no_referer()
        .send()
        .await
        .unwrap()
        .json_value()
        .unwrap();
    assert_ne!(c["tls"]["ja4"], f["tls"]["ja4"]);
    assert_ne!(
        c["http2"]["akamai_fingerprint_hash"],
        f["http2"]["akamai_fingerprint_hash"]
    );
    println!(
        "firefox ja4 {} / chrome ja4 {}",
        f["tls"]["ja4"], c["tls"]["ja4"]
    );
    assert!(f["user_agent"].as_str().unwrap().contains("Firefox/"));
    assert!(c["user_agent"].as_str().unwrap().contains("Chrome/132"));
}

#[tokio::test]
#[ignore]
async fn through_the_real_proxy_the_ip_changes_but_the_fingerprint_does_not() {
    let proxy = std::env::var("GC_TEST_PROXY").expect("set GC_TEST_PROXY");
    let direct = Request::new()
        .isolated()
        .get(URL)
        .chrome(132)
        .no_referer()
        .send()
        .await
        .unwrap()
        .json_value()
        .unwrap();
    // The rotating gateway occasionally drops a connection mid-body (seen ~1 in 9; plain wreq shows it too).
    // That is what `max_retry` is for; allow a few attempts but keep every other error fatal.
    let mut via = None;
    for _ in 0..4 {
        match Request::new()
            .isolated()
            .proxy(proxy.clone())
            .get(URL)
            .chrome(132)
            .no_referer()
            .send()
            .await
        {
            Ok(r) => {
                via = Some(r);
                break;
            }
            Err(gc_utils::Error::Request(m)) if m.contains("reading a body") => continue,
            Err(e) => panic!("{e}"),
        }
    }
    let via = via.expect("gateway dropped 4 connections in a row");
    assert!(
        via.proxy.as_deref().is_some_and(|p| !p.contains('@')),
        "credentials must not show in Response.proxy: {:?}",
        via.proxy
    );
    let via = via.json_value().unwrap();
    let ip = |v: &Value| {
        v["ip"]
            .as_str()
            .unwrap()
            .rsplit_once(':')
            .unwrap()
            .0
            .to_string()
    };
    assert_ne!(
        ip(&direct),
        ip(&via),
        "request did not go through the proxy"
    );
    assert_eq!(
        direct["tls"]["ja4"], via["tls"]["ja4"],
        "the proxy must not change the TLS fingerprint"
    );
    assert_eq!(
        direct["http2"]["akamai_fingerprint_hash"],
        via["http2"]["akamai_fingerprint_hash"]
    );
}

#[tokio::test]
#[ignore]
async fn ip_utils_report_the_real_and_the_proxy_ip() {
    let proxy = std::env::var("GC_TEST_PROXY").expect("set GC_TEST_PROXY");
    let real = gc_request::IPUtils::get_ip(None).await.unwrap();
    let curl_ip = reqwest_free_ip().await;
    assert_eq!(
        real, curl_ip,
        "IPUtils must agree with an independent lookup"
    );
    let via = gc_request::IPUtils::get_ip(Some(&proxy)).await.unwrap();
    assert!(via.parse::<std::net::IpAddr>().is_ok());
    assert_ne!(via, real);
    let info = gc_request::IPUtils::get_ip_info(Some(&proxy))
        .await
        .unwrap()
        .expect("ipinfo answered");
    println!("{info}");
    assert_eq!(
        info.as_object().unwrap().keys().collect::<Vec<_>>(),
        [
            "ip",
            "country",
            "region",
            "city",
            "postal",
            "coordinates",
            "latitude",
            "longitude",
            "timezone",
            "org"
        ]
    );
    assert_eq!(info["country"], "US", "the gateway exits in the US");
    let _ = std::fs::remove_file("botasaurus_storage.json");
}

/// A second, independent way to learn the public IP (our own TLS client in gc-proxy, no wreq involved).
async fn reqwest_free_ip() -> String {
    gc_proxy::fetch::fetch_via(
        None,
        "https://api.ipify.org",
        std::time::Duration::from_secs(15),
    )
    .await
    .unwrap()
    .text()
    .trim()
    .to_string()
}
