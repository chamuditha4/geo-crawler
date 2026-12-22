//! One browser solve unlocks thousands of fast HTTP requests (clearance handoff).
//!
//! Python equivalent: there is none — botasaurus has no way to hand a solved session to `@request`.
//!
//! The browser passes the Cloudflare wall once (`bypass_cloudflare=true`); `export_clearance()` captures the cookies
//! (`cf_clearance`, `__cf_bm`), the exact user agent and the proxy; `Request::with_clearance` replays them with a
//! matching TLS/HTTP2 identity. The clearance stops working if the IP, user agent or fingerprint changes.
//!
//! ```text
//! cargo run -p geocrawler --example cloudflare [url]
//! ```
use geocrawler::prelude::*;
use std::time::Instant;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "https://nopecha.com/demo/cloudflare".into());

    // 1. Solve once in a real browser.
    let driver = Driver::new(DriverConfig {
        headless: true,
        ..DriverConfig::default()
    })
    .await?;
    let t = Instant::now();
    driver
        .get_with(&url, geocrawler::GetOptions::default().bypass(true))
        .await?;
    println!(
        "browser solved {:?} in {:?}",
        driver.title().await?,
        t.elapsed()
    );
    let clearance = driver.export_clearance().await?;
    driver.close().await;
    println!(
        "exported {} cookies for {}",
        clearance.cookies.len(),
        clearance.origin
    );

    // 2. Replay it over plain HTTP, 100 requests, 20 at a time.
    let req = Request::new().with_clearance(clearance);
    let t = Instant::now();
    let mut set = tokio::task::JoinSet::new();
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(20));
    for _ in 0..100 {
        let (req, url, gate) = (req.clone(), url.clone(), gate.clone());
        set.spawn(async move {
            let _permit = gate.acquire().await.ok();
            req.get(&url)
                .send()
                .await
                .map(|r| (r.status_code, r.text().contains("Just a moment")))
        });
    }
    let (mut ok, mut walled) = (0, 0);
    while let Some(r) = set.join_next().await {
        match r? {
            Ok((200, false)) => ok += 1,
            _ => walled += 1,
        }
    }
    println!(
        "{ok}/100 requests passed the wall ({walled} blocked) in {:?}",
        t.elapsed()
    );
    Ok(())
}
