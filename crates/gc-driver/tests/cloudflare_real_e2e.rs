//! Real-web Cloudflare checks (CLAUDE.md §4.3.4). Network + Chrome required; they depend on third-party demo pages
//! and on the exit IP's reputation, so a failure here is information, not necessarily a bug. A screenshot of the page
//! is saved to `target/e2e/` when a check fails. `GC_TEST_PROXY` routes the browser through a proxy.
#![cfg(feature = "e2e")]

use gc_driver::{CloudflareMode, Driver, DriverConfig, WindowSize};

fn cfg() -> DriverConfig {
    DriverConfig {
        headless: std::env::var("GC_E2E_HEADFUL").is_err(),
        enable_xvfb_virtual_display: std::env::var("GC_E2E_HEADFUL").is_ok(),
        window_size: Some(WindowSize::Fixed(1280, 900)),
        proxy: std::env::var("GC_TEST_PROXY")
            .ok()
            .filter(|_| std::env::var("GC_CF_USE_PROXY").is_ok()),
        ..DriverConfig::default()
    }
}

async fn shot(d: &Driver, name: &str) {
    let _ = std::fs::create_dir_all("../../target/e2e");
    let _ = d
        .save_screenshot(Some(&format!(
            "{}/../../target/e2e/{name}.png",
            env!("CARGO_MANIFEST_DIR")
        )))
        .await;
}

#[tokio::test]
#[ignore]
async fn nopecha_full_page_cloudflare_demo() {
    let d = Driver::new(cfg()).await.unwrap();
    d.get("https://nopecha.com/demo/cloudflare").await.unwrap();
    let before = d.get_bot_detected_by().await.unwrap();
    println!(
        "before: opponent = {before:?}, title = {:?}",
        d.title().await.unwrap()
    );
    let r = d
        .detect_and_bypass_cloudflare_with(CloudflareMode::Auto)
        .await;
    println!("bypass result: {r:?}; log {:?}", d.cloudflare_log());
    let detected_after = d.is_bot_detected_by_cloudflare().await.unwrap();
    if r.is_err() || detected_after {
        shot(&d, "nopecha_full_page_failed").await;
    }
    assert!(
        r.is_ok() && !detected_after,
        "Cloudflare full page not passed: {r:?} (log {:?})",
        d.cloudflare_log()
    );
    println!("title after: {:?}", d.title().await.unwrap());
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn nopecha_turnstile_widget_demo() {
    let d = Driver::new(cfg()).await.unwrap();
    d.get("https://nopecha.com/demo/turnstile").await.unwrap();
    let before = d.get_bot_detected_by().await.unwrap();
    println!("before: opponent = {before:?}");
    let t0 = std::time::Instant::now();
    let r = d
        .detect_and_bypass_cloudflare_with(CloudflareMode::Auto)
        .await;
    println!("bypass result: {r:?}; log {:?}", d.cloudflare_log());
    println!("solved in {:?}", t0.elapsed());
    let token = d.wait_for_turnstile_token(10.0).await.unwrap();
    println!("token: {:?}", token.as_ref().map(|t| t.len()));
    shot(&d, "nopecha_turnstile_after").await;
    if r.is_err() || token.is_none() {
        shot(&d, "nopecha_turnstile_failed").await;
    }
    assert!(r.is_ok(), "widget not solved: {r:?}");
    assert!(
        token.is_some_and(|t| t.len() > 20),
        "no Turnstile token after the solve"
    );
    d.close().await;
}
