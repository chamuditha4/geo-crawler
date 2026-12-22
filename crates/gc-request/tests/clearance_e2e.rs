//! Browser -> HTTP clearance handoff against a local gate that checks cookie + user agent + client hints.
#![cfg(feature = "e2e")]

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use gc_driver::{Driver, DriverConfig};
use gc_request::Request;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

async fn gate() -> (String, Arc<AtomicUsize>) {
    let ok = Arc::new(AtomicUsize::new(0));
    let ok2 = ok.clone();
    let app = Router::new()
        // the "challenge solved" page: the browser receives the clearance cookie here
        .route(
            "/",
            get(|| async {
                (
                    [(
                        header::SET_COOKIE,
                        "cf_clearance=SECRET123; Path=/; HttpOnly",
                    )],
                    "<title>solved</title><h1>welcome</h1>",
                )
            }),
        )
        .route(
            "/gate",
            get(move |h: HeaderMap| {
                let ok = ok2.clone();
                async move {
                    let cookie = h.get("cookie").and_then(|v| v.to_str().ok()).unwrap_or("");
                    let ua = h
                        .get("user-agent")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    let hints = h
                        .get("sec-ch-ua")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    // the browser is Chrome <major>: UA and client hints must agree on it
                    let major = ua
                        .split("Chrome/")
                        .nth(1)
                        .and_then(|v| v.split('.').next())
                        .unwrap_or("?");
                    let good = cookie.contains("cf_clearance=SECRET123")
                        && ua.contains("Chrome/")
                        && hints.contains(&format!("\"Chromium\";v=\"{major}\""));
                    if good {
                        ok.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::OK, "cleared").into_response()
                    } else {
                        let r: Response = (StatusCode::FORBIDDEN, "blocked").into_response();
                        r
                    }
                }
            }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://127.0.0.1:{port}"), ok)
}

#[tokio::test]
#[ignore]
async fn one_browser_visit_unlocks_a_hundred_fast_requests() {
    let (base, passed) = gate().await;

    // control: without the clearance the gate says no
    let r = Request::new()
        .get(&format!("{base}/gate"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status_code, 403, "gate must reject a plain client");

    // one real browser visit earns the cookie
    let d = Driver::new(DriverConfig {
        headless: true,
        geo_sync: Some(false),
        ..Default::default()
    })
    .await
    .unwrap();
    d.get(&format!("{base}/")).await.unwrap();
    let cl = d.export_clearance().await.unwrap();
    d.close().await;
    assert_eq!(cl.origin, base);
    assert!(
        cl.cookies
            .iter()
            .any(|c| c.name == "cf_clearance" && c.value == "SECRET123"),
        "{:?}",
        cl.cookies
    );
    assert!(
        cl.user_agent.contains("Chrome/") && !cl.user_agent.contains("Headless"),
        "{}",
        cl.user_agent
    );
    assert!(cl.proxy.is_none());

    // replay: one request, then 100 at once
    let req = Request::new().with_clearance(cl.clone());
    assert_eq!(
        req.get(&format!("{base}/gate"))
            .send()
            .await
            .unwrap()
            .status_code,
        200
    );
    let t = Instant::now();
    let mut tasks = Vec::new();
    for _ in 0..100 {
        let req = req.clone();
        let url = format!("{base}/gate");
        tasks.push(tokio::spawn(async move {
            req.get(&url).send().await.unwrap().status_code
        }));
    }
    let mut ok = 0;
    for t in tasks {
        if t.await.unwrap() == 200 {
            ok += 1;
        }
    }
    println!("100 cleared requests in {:?}", t.elapsed());
    assert_eq!(ok, 100);
    assert_eq!(passed.load(Ordering::SeqCst), 101);

    // the clearance is bound to the identity: a different user agent / client hints no longer pass
    let tampered = Request::new().with_clearance(cl.clone());
    let r = tampered.get(&format!("{base}/gate")).user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/99.0.0.0 Safari/537.36").send().await.unwrap();
    assert_eq!(
        r.status_code, 403,
        "UA that disagrees with the client hints must be rejected"
    );
    let firefox = Request::new()
        .with_clearance(cl)
        .get(&format!("{base}/gate"))
        .browser(gc_request::BrowserKind::Firefox)
        .send()
        .await
        .unwrap();
    assert_eq!(
        firefox.status_code, 403,
        "a Firefox identity carries no Chrome client hints"
    );
}
