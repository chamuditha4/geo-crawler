//! Real-proxy / leak tests. Need Chrome, the internet and a proxy in `GC_TEST_PROXY`
//! (`http://user:pass@host:port`) — the credential is never stored in the repo:
//!
//! ```text
//! GC_TEST_PROXY='http://user:pass@host:port' cargo test -p gc-driver --features e2e --test proxy_e2e -- --ignored --test-threads=1
//! ```
#![cfg(feature = "e2e")]

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::get;
use axum::Router;
use gc_driver::{Driver, DriverConfig};
use gc_proxy::fetch::fetch_via;
use gc_stealth::WebRtcPolicy;
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn proxy() -> String {
    std::env::var("GC_TEST_PROXY")
        .expect("set GC_TEST_PROXY=http://user:pass@host:port to run the proxy e2e tests")
}

fn cfg() -> DriverConfig {
    DriverConfig {
        headless: true,
        proxy: Some(proxy()),
        ..DriverConfig::default()
    }
}

/// The machine's real public IP, fetched directly (no proxy).
async fn real_ip() -> String {
    let r = fetch_via(None, "https://api.ipify.org", Duration::from_secs(20))
        .await
        .expect("direct IP lookup");
    r.text().trim().to_string()
}

fn artifacts_dir() -> std::path::PathBuf {
    let d = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/e2e");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(d).unwrap()
}

/// Every IP address mentioned in ICE candidate lines / SDP text.
fn ips_in(candidates: &[String]) -> Vec<IpAddr> {
    candidates
        .iter()
        .flat_map(|c| c.split_whitespace().map(str::to_string).collect::<Vec<_>>())
        .filter_map(|t| {
            t.trim_matches(|c| c == '[' || c == ']')
                .parse::<IpAddr>()
                .ok()
        })
        .collect()
}

fn is_private(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            v.is_private()
                || v.is_link_local()
                || v.octets()[0] == 100 && (64..128).contains(&v.octets()[1])
        }
        IpAddr::V6(v) => {
            (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

const ICE_JS: &str = r#"
return (async () => {
  const pc = new RTCPeerConnection({iceServers: [
    {urls: 'stun:stun.l.google.com:19302'}, {urls: 'stun:stun1.l.google.com:19302'}, {urls: 'stun:global.stun.twilio.com:3478'}]});
  pc.createDataChannel('probe');
  const candidates = [];
  pc.onicecandidate = e => { if (e.candidate) candidates.push(e.candidate.candidate); };
  await pc.setLocalDescription(await pc.createOffer());
  await new Promise(resolve => {
    const t = setTimeout(resolve, 10000);
    pc.onicegatheringstatechange = () => { if (pc.iceGatheringState === 'complete') { clearTimeout(t); resolve(); } };
  });
  const sdp = pc.localDescription.sdp;
  pc.close();
  return {candidates, sdpCandidates: sdp.split('\n').filter(l => l.startsWith('a=candidate') || l.startsWith('c=')).map(l => l.trim())};
})()
"#;

async fn collect_ice(d: &Driver) -> Vec<String> {
    d.get("data:text/html,<title>ice</title>").await.unwrap();
    let r = d.run_js(ICE_JS, None).await.unwrap();
    let mut all: Vec<String> = r["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    all.extend(
        r["sdpCandidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string()),
    );
    all
}

#[tokio::test]
#[ignore]
async fn browser_exits_through_the_proxy_and_credentials_stay_out_of_chrome() {
    let real = real_ip().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.get("https://api.ipify.org").await.unwrap();
    let seen = d
        .get_text("body", Some(4.0))
        .await
        .unwrap()
        .trim()
        .to_string();
    assert!(seen.parse::<IpAddr>().is_ok(), "ipify returned {seen:?}");
    assert_ne!(seen, real, "the site saw the REAL IP — proxy not used");

    // all of that traffic really went through our forwarder
    let lp = d
        .local_proxy()
        .expect("credentialed proxy -> local forwarder");
    assert!(
        lp.stats()
            .connections
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 1
    );
    assert_eq!(
        lp.stats()
            .auth_failures
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    // Chrome's own command line must carry neither credentials nor the real upstream host
    let cmd = std::fs::read_to_string(format!("/proc/{}/cmdline", d.browser().pid()))
        .unwrap()
        .replace('\0', " ");
    let p = proxy();
    let (userinfo, hostport) = p.trim_start_matches("http://").rsplit_once('@').unwrap();
    assert!(
        !cmd.contains(userinfo.split(':').nth(1).unwrap()),
        "password leaked into argv"
    );
    assert!(!cmd.contains(hostport), "upstream host leaked into argv");
    assert!(cmd.contains(&format!("--proxy-server={}", d.local_proxy_url().unwrap())));
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn webrtc_cannot_leak_real_or_private_ip_through_the_proxy() {
    let real = real_ip().await;
    let real_ip: IpAddr = real.parse().unwrap();

    // CONTROL: no proxy + Chrome's default policy must show addresses, otherwise this test proves nothing.
    let c = Driver::new(DriverConfig {
        headless: true,
        webrtc: WebRtcPolicy::Default,
        geo_sync: Some(false),
        ..DriverConfig::default()
    })
    .await
    .unwrap();
    let control = collect_ice(&c).await;
    c.close().await;
    let control_ips = ips_in(&control);
    println!("control candidates: {control:?}");
    assert!(
        control_ips.iter().any(|ip| *ip == real_ip || is_private(ip)),
        "control run produced no real/private address ({control:?}) — this machine cannot exercise the leak, test is inconclusive"
    );

    // PROTECTED: through the proxy, default policy (ProxyOnly).
    let d = Driver::new(cfg()).await.unwrap();
    assert_eq!(d.config().webrtc, WebRtcPolicy::ProxyOnly);
    let cands = collect_ice(&d).await;
    println!("protected candidates: {cands:?}");
    for ip in ips_in(&cands) {
        assert_ne!(ip, real_ip, "REAL public IP leaked via WebRTC: {cands:?}");
        assert!(
            !is_private(&ip) || ip.is_unspecified(),
            "private/LAN IP leaked via WebRTC: {ip} in {cands:?}"
        );
    }
    d.close().await;

    // Asking for the unsafe Default policy WITH a proxy is overruled.
    let d = Driver::new(DriverConfig {
        webrtc: WebRtcPolicy::Default,
        ..cfg()
    })
    .await
    .unwrap();
    assert_eq!(d.config().webrtc, WebRtcPolicy::ProxyOnly);
    assert!(d.config().webrtc_warning.is_some());
    for ip in ips_in(&collect_ice(&d).await) {
        assert_ne!(ip, real_ip, "real IP leaked although Default was upgraded");
        assert!(!is_private(&ip) || ip.is_unspecified());
    }
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn webrtc_policy_is_enforced_in_the_profile_flags_and_js() {
    let d = Driver::new(cfg()).await.unwrap();
    let cmd = std::fs::read_to_string(format!("/proc/{}/cmdline", d.browser().pid()))
        .unwrap()
        .replace('\0', " ");
    assert!(
        cmd.contains("--force-webrtc-ip-handling-policy=disable_non_proxied_udp"),
        "{cmd}"
    );
    assert!(
        !cmd.contains("WebRtcHideLocalIpsWithMdns"),
        "mDNS obfuscation must stay on"
    );
    let prefs: Value = serde_json::from_str(
        &std::fs::read_to_string(d.config().profile_directory.join("Default/Preferences")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        prefs["webrtc"]["ip_handling_policy"],
        "disable_non_proxied_udp"
    );
    assert_eq!(prefs["webrtc"]["multiple_routes_enabled"], false);
    assert_eq!(prefs["webrtc"]["nonproxied_udp_enabled"], false);
    d.get("data:text/html,x").await.unwrap();
    assert_eq!(
        d.run_js("return typeof RTCPeerConnection", None)
            .await
            .unwrap(),
        json!("function"),
        "ProxyOnly keeps WebRTC working"
    );
    d.close().await;

    let d = Driver::new(DriverConfig {
        webrtc: WebRtcPolicy::Disabled,
        ..cfg()
    })
    .await
    .unwrap();
    d.get("data:text/html,x").await.unwrap();
    for api in [
        "RTCPeerConnection",
        "webkitRTCPeerConnection",
        "RTCDataChannel",
    ] {
        assert_eq!(
            d.run_js(&format!("return typeof window.{api}"), None)
                .await
                .unwrap(),
            json!("undefined"),
            "{api} should be gone"
        );
    }
    d.close().await;
}

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Option<String>>>);

#[tokio::test]
#[ignore]
async fn geo_sync_aligns_timezone_locale_and_accept_language_with_the_exit() {
    let (seen, app) = {
        let seen = Seen::default();
        let app = Router::new()
            .route(
                "/h",
                get(|State(s): State<Seen>, h: HeaderMap| async move {
                    *s.0.lock().unwrap() = h
                        .get("accept-language")
                        .and_then(|v| v.to_str().ok())
                        .map(String::from);
                    "ok"
                }),
            )
            .with_state(seen.clone());
        (seen, app)
    };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let d = Driver::new(cfg()).await.unwrap();
    let geo = d.geo().expect("geo-sync should resolve the exit").clone();
    println!("exit: {geo:?}");
    d.get(&format!("http://127.0.0.1:{port}/h")).await.unwrap();
    let want_locale =
        gc_stealth::geo::locale_for_country(&geo.country_code).expect("country in locale table");

    // 1. JS-visible timezone + offset + locale
    assert_eq!(
        d.run_js(
            "return Intl.DateTimeFormat().resolvedOptions().timeZone",
            None
        )
        .await
        .unwrap(),
        json!(geo.timezone)
    );
    assert_eq!(
        d.run_js("return navigator.language", None).await.unwrap(),
        json!(want_locale)
    );
    let langs = d.run_js("return navigator.languages", None).await.unwrap();
    assert_eq!(langs[0], json!(want_locale), "{langs}");
    // 2. HTTP header seen by a server
    let al = seen
        .0
        .lock()
        .unwrap()
        .clone()
        .expect("server saw a request");
    assert_eq!(
        al,
        gc_stealth::geo::accept_language_header(want_locale),
        "Accept-Language must be exactly what a real browser sends"
    );
    assert_eq!(
        al.matches("q=").count(),
        al.matches(';').count(),
        "doubled q-weights: {al}"
    );
    assert!(!al.contains(";q=0.9;q="), "malformed Accept-Language: {al}");
    // 3. launch flag
    let cmd = std::fs::read_to_string(format!("/proc/{}/cmdline", d.browser().pid()))
        .unwrap()
        .replace('\0', " ");
    assert!(cmd.contains(&format!("--lang={want_locale}")), "{cmd}");

    // 4. geolocation follows once permission is granted
    d.grant_all_permissions().await.unwrap();
    d.get(&format!("http://127.0.0.1:{port}/h")).await.unwrap(); // localhost is a secure context; data: URLs are not
    let pos = d
        .run_js("return new Promise((ok, no) => navigator.geolocation.getCurrentPosition(p => ok([p.coords.latitude, p.coords.longitude]), e => no(e.message)))", None)
        .await
        .unwrap();
    assert!(
        (pos[0].as_f64().unwrap() - geo.latitude).abs() < 0.01
            && (pos[1].as_f64().unwrap() - geo.longitude).abs() < 0.01,
        "{pos} vs {geo:?}"
    );
    d.close().await;

    // geo_sync = false leaves the machine's own timezone alone
    let d = Driver::new(DriverConfig {
        geo_sync: Some(false),
        ..cfg()
    })
    .await
    .unwrap();
    assert!(d.geo().is_none());
    let cmd = std::fs::read_to_string(format!("/proc/{}/cmdline", d.browser().pid()))
        .unwrap()
        .replace('\0', " ");
    assert!(!cmd.contains("--lang="));
    d.close().await;
}

/// Visit browserleaks.com the way a human would and inspect what it reports.
async fn browserleaks_text(d: &Driver, path: &str, name: &str, settle: f64) -> String {
    d.get(&format!("https://browserleaks.com/{path}"))
        .await
        .unwrap();
    d.sleep(settle).await;
    let text = d
        .run_js("return document.body.innerText", None)
        .await
        .unwrap()
        .as_str()
        .unwrap_or("")
        .to_string();
    let shot = artifacts_dir().join(format!("{name}.png"));
    d.save_screenshot(Some(shot.to_str().unwrap()))
        .await
        .unwrap();
    std::fs::write(artifacts_dir().join(format!("{name}.txt")), &text).unwrap();
    text
}

#[tokio::test]
#[ignore]
async fn browserleaks_ip_and_webrtc_pages_never_show_the_real_ip() {
    let real = real_ip().await;
    println!("real IP = {real}");

    // CONTROL: the page really does print the visitor's IP when nothing is protecting it.
    let c = Driver::new(DriverConfig {
        headless: true,
        webrtc: WebRtcPolicy::Default,
        geo_sync: Some(false),
        ..DriverConfig::default()
    })
    .await
    .unwrap();
    let t = browserleaks_text(&c, "ip", "browserleaks_ip_control", 4.0).await;
    c.close().await;
    assert!(t.contains(&real), "control: browserleaks.com/ip did not show the real IP — page layout changed or blocked:\n{t}");

    // PROTECTED
    let d = Driver::new(cfg()).await.unwrap();
    for (path, settle) in [("ip", 4.0), ("webrtc", 12.0)] {
        let text =
            browserleaks_text(&d, path, &format!("browserleaks_{path}_protected"), settle).await;
        assert!(
            !text.contains(&real),
            "browserleaks.com/{path} shows the REAL IP {real}:\n{text}"
        );
        assert!(text.len() > 200, "page did not render (blocked?): {text}");
    }
    let text =
        std::fs::read_to_string(artifacts_dir().join("browserleaks_webrtc_protected.txt")).unwrap();
    println!(
        "--- browserleaks webrtc (protected) ---\n{}",
        text.lines().take(60).collect::<Vec<_>>().join("\n")
    );
    // no RFC1918 / link-local addresses on the page either
    for tok in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        if let Ok(ip) = tok.trim_matches(|c| c == '[' || c == ']').parse::<IpAddr>() {
            assert!(
                !is_private(&ip),
                "private address {ip} shown by browserleaks webrtc page"
            );
        }
    }
    d.close().await;
}
