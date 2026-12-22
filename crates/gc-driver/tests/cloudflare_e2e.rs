//! Phase 6c: the bot-detection / Cloudflare state machines against fake pages (CLAUDE.md §4.3.4): a fake
//! "Just a moment..." interstitial, a fake Turnstile widget (host div with a closed shadow root → cross-site iframe →
//! closed shadow root with the checkbox, `#success` / `#fail` states) and a ray-id change. Timings are shrunk;
//! messages are asserted byte for byte. Need Chrome: `cargo test --workspace --features e2e -- --ignored`
#![cfg(feature = "e2e")]

use axum::extract::Query;
use axum::http::{header, HeaderMap};
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use axum::Router;
use gc_driver::driver::GetOptions;
use gc_driver::{
    CloudflareMode, CloudflareTimings, Driver, DriverConfig, HumanProfile, Opponent, WindowSize,
};
use gc_utils::Error;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

const FRAME: &str = r#"<!doctype html><body style="margin:0"><script>
const q = new URLSearchParams(location.search), mode = q.get('mode');
const root = document.body.attachShadow({mode: 'closed'});
root.innerHTML = (mode === 'nocheckbox' ? '' : '<input type="checkbox" id="cb" style="margin:20px;width:24px;height:24px">') +
  '<div id="msg"></div><div id="success" style="display:none"></div><div id="fail" style="display:none"></div>';
const $ = s => root.querySelector(s);
const cb = $('#cb');
if (cb) cb.addEventListener('click', e => {
  parent.postMessage({type: 'click', trusted: e.isTrusted, x: e.clientX, y: e.clientY, mode}, '*');
  if (mode === 'ok') { $('#success').style.cssText = 'display: grid; visibility: visible;'; parent.postMessage({type: 'solved'}, '*'); }
  else if (mode === 'fail') $('#fail').style.cssText = 'display: grid; visibility: visible;';
  else if (mode === 'slow') $('#msg').textContent = 'Verification is taking longer than expected';
  else if (mode === 'reissue') parent.postMessage({type: 'reissue'}, '*');
});
if (q.get('auto')) setTimeout(() => parent.postMessage({type: 'solved'}, '*'), +q.get('auto'));
</script></body>"#;

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="65"><rect width="300" height="65" fill="#eee"/>
<script>document.addEventListener('click', e => parent.postMessage({type: 'click', trusted: e.isTrusted, x: e.clientX, y: e.clientY, mode: 'svg'}, '*'));</script></svg>"##;

fn page(kind: &str, mode: &str, auto: Option<&str>, host: &str) -> String {
    let full = kind == "full";
    let host = host.replace("127.0.0.1", "localhost");
    let frame = if mode == "closed" {
        format!("http://{host}/cf/svg")
    } else {
        format!(
            "http://{host}/cf/frame?mode={mode}{}",
            auto.map(|a| format!("&auto={a}")).unwrap_or_default()
        )
    };
    let ray = if full {
        r#"<div class="ray-id">Ray ID: <code id="ray">RAY1</code></div>"#
    } else {
        ""
    };
    format!(
        r#"<!doctype html><title>{title}</title><body style="margin:0">{ray}
<div id="wrap" style="width:300px;margin:40px 0 0 20px"><div id="host" style="width:300px;height:65px"></div><input type="hidden" name="cf-turnstile-response" value=""></div>
<script>
const FULL = {full};
const host = document.getElementById('host');
const sr = host.attachShadow({{mode: 'closed'}});
sr.innerHTML = '<iframe src="{frame}" style="width:300px;height:65px;border:0"></iframe>';
window.clicks = [];
addEventListener('message', e => {{
  const d = e.data;
  if (d.type === 'click') clicks.push(d);
  if (d.type === 'solved') {{
    document.querySelector('[name=cf-turnstile-response]').value = 'TOKEN123';
    if (FULL) setTimeout(() => {{ document.title = 'Real page'; document.getElementById('wrap').remove(); document.body.insertAdjacentHTML('beforeend', '<h1 id="passed">PASSED</h1>'); }}, 300);
  }}
  if (d.type === 'reissue') {{
    document.getElementById('ray').textContent = 'RAY2';
    sr.innerHTML = '<iframe src="http://{host}/cf/frame?mode=stuck" style="width:300px;height:65px;border:0"></iframe>';
  }}
}});
</script></body>"#,
        title = if full { "Just a moment..." } else { "Sign in" },
    )
}

async fn server() -> String {
    async fn host_of(h: &HeaderMap) -> String {
        h.get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    }
    let app = Router::new()
        .route(
            "/cf/page",
            get(|h: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                Html(page(q.get("kind").map_or("widget", |s| s), q.get("mode").map_or("ok", |s| s), q.get("auto").map(String::as_str), &host_of(&h).await))
            }),
        )
        .route("/cf/frame", get(|| async { Html(FRAME) }))
        .route("/cf/svg", get(|| async { ([(header::CONTENT_TYPE, "image/svg+xml")], SVG).into_response() }))
        .route("/cf/invisible", get(|| async { Html(r#"<title>Form</title><div id="cf-invisible-turnstile"><input name="cf-turnstile-response" value="x"></div>"#) }))
        .route("/px", get(|| async { Html("<title>Blocked</title><h1>Please verify you are a human</h1>") }))
        .route("/plain", get(|| async { Html("<title>Plain</title><h1>hello</h1>") }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{a}")
}

fn cfg() -> DriverConfig {
    DriverConfig {
        headless: true,
        window_size: Some(WindowSize::Fixed(1280, 900)),
        cloudflare_timings: CloudflareTimings::scaled(0.1),
        human: HumanProfile::parity().with_seed(3),
        ..DriverConfig::default()
    }
}

async fn open(base: &str, path: &str, c: DriverConfig) -> Driver {
    let d = Driver::new(c).await.unwrap();
    d.get(&format!("{base}{path}")).await.unwrap();
    d
}

async fn clicks(d: &Driver) -> Vec<Value> {
    d.run_js("return window.clicks || []", None)
        .await
        .unwrap()
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn last_msg(d: &Driver) -> String {
    d.cloudflare_log().last().cloned().unwrap_or_default()
}

#[tokio::test]
#[ignore]
async fn detection_tells_cloudflare_perimeterx_and_nothing_apart() {
    let base = server().await;
    let d = Driver::new(cfg()).await.unwrap();
    for (path, want) in [
        ("/plain", None),
        ("/cf/page?kind=full&mode=ok", Some(Opponent::Cloudflare)), // title
        ("/cf/page?kind=widget&mode=ok", Some(Opponent::Cloudflare)), // visible widget
        ("/cf/invisible", None), // invisible Turnstile is NOT a detection
        ("/px", Some(Opponent::PerimeterX)),
    ] {
        d.get(&format!("{base}{path}")).await.unwrap();
        assert_eq!(d.get_bot_detected_by().await.unwrap(), want, "{path}");
        assert_eq!(d.is_bot_detected().await.unwrap(), want.is_some());
        assert_eq!(
            d.is_bot_detected_by_cloudflare().await.unwrap(),
            want == Some(Opponent::Cloudflare)
        );
    }
    // PerimeterX is detection-only: Auto leaves it alone.
    d.detect_and_bypass_cloudflare().await.unwrap();
    assert!(d.cloudflare_log().is_empty());
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn full_page_challenge_is_solved_with_a_trusted_hidden_cursor_click() {
    let base = server().await;
    let mut c = cfg();
    c.show_cursor = Some(true); // the solver must hide it
    let d = open(&base, "/cf/page?kind=full&mode=ok", c).await;
    assert_eq!(d.title().await.unwrap(), "Just a moment...");
    assert!(!d.is_human_mode_enabled());
    d.detect_and_bypass_cloudflare().await.unwrap();
    assert_eq!(d.title().await.unwrap(), "Real page");
    assert!(d.select("#passed", None).await.unwrap().is_some());
    let cl = clicks(&d).await;
    assert_eq!(cl.len(), 1, "{cl:?}");
    assert_eq!(
        cl[0]["trusted"],
        json!(true),
        "the checkbox click must be a real input event"
    );
    assert!(
        cl[0]["x"].as_f64().unwrap() > 20.0 && cl[0]["y"].as_f64().unwrap() > 20.0,
        "inside the 24 px checkbox (margin 20): {:?}",
        cl[0]
    );
    // behaviour is restored: human mode off again, cursor movements still enabled, and no red dot was ever drawn
    assert!(!d.is_human_mode_enabled());
    assert!(
        d.show_cursor_movements(true).await,
        "the show-cursor setting was restored"
    );
    assert_eq!(d.run_js("return [...document.body.children].some(e => e.tagName === 'SPAN' && e.style.backgroundColor)", None).await.unwrap(), json!(false));
    assert!(d.cloudflare_log().is_empty());
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn full_page_failure_branches_print_pythons_exact_messages() {
    let base = server().await;
    let c = cfg();
    for (mode, msg) in [
        (
            "nocheckbox",
            "Cloudflare has not given us a captcha. Exiting ...",
        ),
        ("reissue", "Cloudflare has detected us. Exiting ..."),
        (
            "stuck",
            "Cloudflare is taking too long to verify Captcha Submission. Exiting ...",
        ),
    ] {
        let d = open(&base, &format!("/cf/page?kind=full&mode={mode}"), c.clone()).await;
        let t = std::time::Instant::now();
        let r = d.detect_and_bypass_cloudflare().await;
        assert!(
            matches!(r, Err(Error::CloudflareDetection)),
            "{mode}: {r:?}"
        );
        assert_eq!(d.cloudflare_log(), vec![msg.to_string()], "{mode}");
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "{mode}: shrunk timings must apply"
        );
        d.close().await;
    }
    // navigation-level bypass raises the same error, and the driver default applies when the call says nothing
    let d = Driver::new(DriverConfig {
        cloudflare: CloudflareMode::Auto,
        ..c.clone()
    })
    .await
    .unwrap();
    let r = d.get(&format!("{base}/cf/page?kind=full&mode=stuck")).await;
    assert!(
        matches!(r, Err(Error::CloudflareDetection)),
        "{:?}",
        r.as_ref().err()
    );
    // an explicit `bypass_cloudflare=false` overrides the driver default
    d.get_with(
        &format!("{base}/cf/page?kind=full&mode=stuck"),
        GetOptions::default().bypass(false),
    )
    .await
    .unwrap();
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn widget_flows_token_failure_slow_and_coordinate_click() {
    let base = server().await;
    let c = cfg();
    // solved: the token appears
    let d = open(&base, "/cf/page?kind=widget&mode=ok", c.clone()).await;
    d.detect_and_bypass_cloudflare().await.unwrap();
    assert_eq!(
        d.get_turnstile_token().await.unwrap().as_deref(),
        Some("TOKEN123")
    );
    assert_eq!(clicks(&d).await.len(), 1);
    assert_eq!(clicks(&d).await[0]["trusted"], json!(true));
    d.close().await;
    // no token before solving
    let d = open(&base, "/cf/page?kind=widget&mode=ok", c.clone()).await;
    assert_eq!(d.get_turnstile_token().await.unwrap(), None);
    d.close().await;
    for (mode, msg) in [
        ("fail", "Cloudflare has detected us. Exiting ..."),
        ("slow", "Cloudflare has detected us. Exiting ..."),
        (
            "nocheckbox",
            "Cloudflare has not given us a captcha. Exiting ...",
        ),
    ] {
        let d = open(
            &base,
            &format!("/cf/page?kind=widget&mode={mode}"),
            c.clone(),
        )
        .await;
        let r = d.detect_and_bypass_cloudflare().await;
        assert!(
            matches!(r, Err(Error::CloudflareDetection)),
            "{mode}: {r:?}"
        );
        assert_eq!(d.cloudflare_log(), vec![msg.to_string()], "{mode}");
        d.close().await;
    }
    // A widget whose inside cannot be inspected is clicked by coordinates: 30 px from the host's left edge, vertically
    // centred, ±5 px. Host is at (20, 40) and 300×65, so the click lands at frame-local x ∈ [25, 35], y ∈ [27.5, 37.5].
    for _ in 0..3 {
        let d = open(&base, "/cf/page?kind=widget&mode=closed", c.clone()).await;
        d.detect_and_bypass_cloudflare().await.unwrap();
        let cl = clicks(&d).await;
        assert_eq!(cl.len(), 1, "{cl:?}");
        let (x, y) = (cl[0]["x"].as_f64().unwrap(), cl[0]["y"].as_f64().unwrap());
        assert!(
            (24.5..=35.5).contains(&x) && (27.0..=38.0).contains(&y),
            "coordinate click at ({x}, {y})"
        );
        assert_eq!(cl[0]["trusted"], json!(true));
        assert!(!d.is_human_mode_enabled());
        d.close().await;
    }
}

#[tokio::test]
#[ignore]
async fn modes_restrict_what_is_solved() {
    let base = server().await;
    let c = cfg();
    // FullPageOnly leaves a widget alone; WidgetOnly leaves the interstitial alone.
    let d = open(&base, "/cf/page?kind=widget&mode=ok", c.clone()).await;
    d.detect_and_bypass_cloudflare_with(CloudflareMode::FullPageOnly)
        .await
        .unwrap();
    assert!(
        clicks(&d).await.is_empty(),
        "FullPageOnly must not click a widget"
    );
    d.detect_and_bypass_cloudflare_with(CloudflareMode::WidgetOnly)
        .await
        .unwrap();
    assert_eq!(clicks(&d).await.len(), 1);
    d.close().await;
    let d = open(&base, "/cf/page?kind=full&mode=ok", c.clone()).await;
    d.detect_and_bypass_cloudflare_with(CloudflareMode::WidgetOnly)
        .await
        .unwrap();
    assert!(
        clicks(&d).await.is_empty(),
        "WidgetOnly must not click the interstitial"
    );
    assert_eq!(d.title().await.unwrap(), "Just a moment...");
    d.detect_and_bypass_cloudflare_with(CloudflareMode::FullPageOnly)
        .await
        .unwrap();
    assert_eq!(d.title().await.unwrap(), "Real page");
    d.close().await;
    // Off does nothing at all.
    let d = open(&base, "/cf/page?kind=full&mode=ok", c.clone()).await;
    d.detect_and_bypass_cloudflare_with(CloudflareMode::Off)
        .await
        .unwrap();
    assert!(clicks(&d).await.is_empty());
    d.close().await;

    // WaitOnly: a non-interactive challenge that clears by itself is waited out, without a single click...
    let d = open(
        &base,
        "/cf/page?kind=full&mode=nocheckbox&auto=1200",
        c.clone(),
    )
    .await;
    d.detect_and_bypass_cloudflare_with(CloudflareMode::WaitOnly {
        timeout: Duration::from_secs(10),
    })
    .await
    .unwrap();
    assert_eq!(d.title().await.unwrap(), "Real page");
    assert!(clicks(&d).await.is_empty());
    d.close().await;
    // ...and one that never clears times out.
    let d = open(&base, "/cf/page?kind=full&mode=ok", c.clone()).await;
    let r = d
        .detect_and_bypass_cloudflare_with(CloudflareMode::WaitOnly {
            timeout: Duration::from_millis(600),
        })
        .await;
    assert!(matches!(r, Err(Error::CloudflareDetection)));
    assert_eq!(
        last_msg(&d),
        "Cloudflare did not clear by itself within 0.6 seconds. Exiting ..."
    );
    assert!(
        clicks(&d).await.is_empty(),
        "WaitOnly never clicks, even with a checkbox on screen"
    );
    d.close().await;

    // AutoThenManual: Auto fails, then the manual prompt runs (stdin is /dev/null here, so it returns at once) and the
    // re-check still finds the wall. A nothing-to-do page never prompts.
    // SAFETY: redirecting fd 0 to /dev/null for this test process only.
    unsafe {
        let fd = libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY);
        libc::dup2(fd, 0);
    }
    let d = open(&base, "/plain", c.clone()).await;
    d.detect_and_bypass_cloudflare_with(CloudflareMode::Manual)
        .await
        .unwrap();
    assert!(d.cloudflare_log().is_empty(), "no wall, no prompt");
    d.close().await;
    let d = open(&base, "/cf/page?kind=full&mode=stuck", c.clone()).await;
    let r = d
        .detect_and_bypass_cloudflare_with(CloudflareMode::AutoThenManual)
        .await;
    assert!(matches!(r, Err(Error::CloudflareDetection)));
    let log = d.cloudflare_log();
    assert_eq!(
        log[0],
        "Cloudflare is taking too long to verify Captcha Submission. Exiting ..."
    );
    assert_eq!(
        log[1],
        "Manual captcha solve requested (prompt_to_solve_captcha)"
    );
    assert_eq!(
        clicks(&d).await.len(),
        1,
        "Auto clicked once before giving up"
    );
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn detection_failure_reports_a_ban_on_the_proxy_lease() {
    use gc_proxy::{ProxySpec, ProxyTimeline, TimelineConfig};
    let base = server().await;
    // Loopback pages are never proxied by Chrome, so a fake upstream is enough to have a real lease.
    let tl = ProxyTimeline::new(
        TimelineConfig::default(),
        vec![
            ProxySpec::new("http://user:pass@203.0.113.1:8000"),
            ProxySpec::new("http://user:pass@203.0.113.2:8000"),
        ],
    )
    .unwrap();
    let session = tl.session("cf", "item").unwrap();
    let lease = session.lease();
    let mut c = cfg();
    c.proxy_session = Some(session.clone());
    c.geo_sync = Some(false);
    let d = open(&base, "/cf/page?kind=full&mode=stuck", c).await;
    assert!(!lease.is_done());
    let r = d.detect_and_bypass_cloudflare().await;
    assert!(matches!(r, Err(Error::CloudflareDetection)));
    assert!(
        lease.is_done(),
        "the lease must have been finished with an outcome"
    );
    // report columns: proxy, uses, success%, bans, avg_ms, cooldown_s
    let report = tl.report();
    let row = report
        .lines()
        .find(|l| l.starts_with(lease.proxy_id()))
        .unwrap_or_else(|| panic!("{report}"));
    assert_eq!(
        row.split_whitespace().nth(3),
        Some("1"),
        "one ban on the leased proxy:\n{report}"
    );
    d.close().await;
}

/// Regression for a real leak found against Cloudflare: cross-site iframes (where Turnstile runs) and workers are
/// separate CDP targets, so the page's `Network.setUserAgentOverride` never reached them and a headless Chrome showed
/// `HeadlessChrome/…` *inside the widget* — real Cloudflare then rejected every click.
#[tokio::test]
#[ignore]
async fn cross_site_frames_and_workers_see_the_same_identity_as_the_page() {
    let base = server().await;
    let d = open(&base, "/cf/page?kind=widget&mode=ok", cfg()).await;
    let parent = d
        .select(gc_driver::cloudflare::detect::TURNSTILE_SELECTOR, None)
        .await
        .unwrap()
        .unwrap()
        .parent()
        .await
        .unwrap()
        .unwrap();
    let root = parent.get_shadow_root(None).await.unwrap().unwrap();
    let frame = root.select("iframe", None).await.unwrap().unwrap();
    assert!(
        frame
            .iframe_url()
            .await
            .unwrap()
            .starts_with("http://localhost:"),
        "the frame must be cross-site (its own target)"
    );
    let body = frame.select("body", None).await.unwrap().unwrap();
    let probe =
        "(el) => [navigator.userAgent, navigator.userAgentData.brands.map(b => b.brand).join(',')]";
    let in_frame = body.run_js(probe, None).await.unwrap();
    let in_page = d.run_js("return [navigator.userAgent, navigator.userAgentData.brands.map(b => b.brand).join(',')]", None).await.unwrap();
    assert_eq!(in_frame, in_page, "frame and page must agree");
    assert!(
        !in_frame[0].as_str().unwrap().contains("Headless"),
        "{in_frame}"
    );
    assert!(
        !in_frame[1].as_str().unwrap().contains("Headless"),
        "{in_frame}"
    );
    // a dedicated worker created by the page
    let w = d
        .run_js("return new Promise(r => { const w = new Worker(URL.createObjectURL(new Blob(['postMessage(navigator.userAgent)']))); w.onmessage = e => r(e.data); })", None)
        .await
        .unwrap();
    assert_eq!(w, in_page[0]);
    // ...and a worker created *inside* the cross-site frame (a grandchild target)
    let fw = body
        .run_js("(el) => new Promise(r => { const w = new Worker(URL.createObjectURL(new Blob(['postMessage(navigator.userAgent)']))); w.onmessage = e => r(e.data); })", None)
        .await
        .unwrap();
    assert_eq!(fw, in_page[0], "nested targets are covered too");
    // the frame loaded fine, i.e. no target was left paused waiting for a debugger
    assert!(d
        .select(gc_driver::cloudflare::detect::TURNSTILE_SELECTOR, None)
        .await
        .unwrap()
        .is_some());
    d.close().await;
}
