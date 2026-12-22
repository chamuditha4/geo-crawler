//! UA string, client hints and platform must describe one browser (CLAUDE.md §5.3). Needs Chrome + internet.
#![cfg(feature = "e2e")]

use gc_driver::{Driver, DriverConfig, UserAgent};
use serde_json::{json, Value};

const PROBE: &str = r#"
return (async () => {
  const d = navigator.userAgentData;
  const h = await d.getHighEntropyValues(['architecture','bitness','fullVersionList','platformVersion','uaFullVersion']);
  return {ua: navigator.userAgent, brands: d.brands.map(b => b.brand + '/' + b.version), platform: d.platform,
          navPlatform: navigator.platform, mobile: d.mobile, fullVersionList: h.fullVersionList.map(b => b.brand + '/' + b.version),
          uaFullVersion: h.uaFullVersion, arch: h.architecture, platformVersion: h.platformVersion};
})()
"#;

fn major(ua: &str) -> String {
    ua.split("Chrome/")
        .nth(1)
        .unwrap()
        .split('.')
        .next()
        .unwrap()
        .to_string()
}

async fn probe(cfg: DriverConfig) -> Value {
    let d = Driver::new(cfg).await.unwrap();
    d.get("https://example.com/").await.unwrap();
    let v = d.run_js(PROBE, None).await.unwrap();
    d.close().await;
    v
}

#[tokio::test]
#[ignore]
async fn headless_client_hints_match_the_user_agent() {
    let v = probe(DriverConfig {
        headless: true,
        geo_sync: Some(false),
        ..Default::default()
    })
    .await;
    println!("{v:#}");
    let ua = v["ua"].as_str().unwrap();
    let m = major(ua);
    assert!(!ua.contains("Headless"));
    let brands: Vec<&str> = v["brands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap())
        .collect();
    assert!(
        brands.contains(&format!("Chromium/{m}").as_str()),
        "{brands:?}"
    );
    assert!(
        brands.contains(&format!("Google Chrome/{m}").as_str()),
        "{brands:?}"
    );
    assert!(brands.iter().all(|b| !b.contains("Headless")), "{brands:?}");
    assert_eq!(v["platform"], "Linux");
    assert!(v["navPlatform"].as_str().unwrap().starts_with("Linux"));
    assert!(
        v["uaFullVersion"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{m}.")),
        "{v}"
    );
    assert!(!v["fullVersionList"].as_array().unwrap().is_empty());
    assert!(v["fullVersionList"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b.as_str().unwrap().starts_with("Google Chrome/")));
}

#[tokio::test]
#[ignore]
async fn custom_user_agent_gets_matching_hints_and_platform() {
    let win = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.6099.109 Safari/537.36";
    let v = probe(DriverConfig {
        headless: true,
        geo_sync: Some(false),
        user_agent: Some(UserAgent::Custom(win.into())),
        ..Default::default()
    })
    .await;
    println!("{v:#}");
    assert_eq!(v["ua"], win);
    assert_eq!(v["platform"], "Windows");
    assert_eq!(v["navPlatform"], "Win32");
    assert_eq!(v["mobile"], false);
    let brands = v["brands"].to_string();
    assert!(
        brands.contains("Chromium/120") && brands.contains("Google Chrome/120"),
        "{brands}"
    );
    assert_eq!(v["uaFullVersion"], json!("120.0.6099.109"));
}
