//! Browser end-to-end tests. Need Chrome; run with:
//! `cargo test --workspace --features e2e -- --ignored`
#![cfg(feature = "e2e")]

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use axum::Router;
use gc_driver::driver::GetOptions;
use gc_driver::{Driver, DriverConfig, Wait};
use gc_utils::Error;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Default)]
struct Hits {
    img: Arc<AtomicUsize>,
    referer: Arc<std::sync::Mutex<Option<String>>>,
}

async fn spawn_server() -> (String, Hits) {
    let hits = Hits::default();
    let app = Router::new()
        .route("/", get(|| async {
            Html(r#"<!doctype html><title>Home</title><h1>Hello Geo</h1>
<a id="next" href="/b">go</a><input id="name" value="">
<button id="btn" onclick="document.getElementById('out').textContent='clicked:'+document.getElementById('name').value">Go</button>
<div id="out"></div><ul><li class="i">1</li><li class="i">2</li><li class="i">3</li></ul>
<img src="/img.png" width=1 height=1>"#)
        }))
        .route("/a", get(|| async { Html("<title>A</title><h1>A</h1>") }))
        .route("/b", get(|| async { Html("<title>B</title><h1>B</h1>") }))
        .route("/late", get(|| async {
            Html(r#"<h1>late</h1><script>setTimeout(()=>{const d=document.createElement('p');d.id='late';d.textContent='here';document.body.appendChild(d)},700)</script>"#)
        }))
        .route("/cookie", get(|| async {
            ([(header::SET_COOKIE, "NID=abc123; Path=/")], Html("<h1>cookie</h1>"))
        }))
        .route("/img.png", get(|State(h): State<Hits>| async move {
            h.img.fetch_add(1, Ordering::SeqCst);
            (StatusCode::OK, [(header::CONTENT_TYPE, "image/png")], vec![0u8; 8])
        }))
        .route("/ref", get(|State(h): State<Hits>, headers: HeaderMap| async move {
            *h.referer.lock().unwrap() = headers.get(header::REFERER).and_then(|v| v.to_str().ok()).map(String::from);
            Html("<h1>ref</h1>").into_response()
        }))
        .with_state(hits.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), hits)
}

fn cfg() -> DriverConfig {
    DriverConfig {
        headless: true,
        ..DriverConfig::default()
    }
}

fn pid_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// True while any process still belongs to the process group `pgid`.
fn group_alive(pgid: u32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc_kill(-(pgid as i32), 0) == 0 }
}
extern "C" {
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}

async fn wait_gone(pgid: u32) -> bool {
    for _ in 0..50 {
        if !group_alive(pgid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
#[ignore]
async fn open_page_extract_h1_screenshot() {
    let (base, _) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/")).await.unwrap();

    assert_eq!(
        d.get_text("h1", Some(Wait::SHORT)).await.unwrap(),
        "Hello Geo"
    );
    assert_eq!(d.title().await.unwrap(), "Home");
    assert_eq!(d.current_url().await.unwrap(), format!("{base}/"));
    assert_eq!(d.count("li.i", None).await.unwrap(), 3);
    assert_eq!(d.select_all("li.i", None).await.unwrap().len(), 3);
    assert!(d.select("#nope", None).await.unwrap().is_none());
    assert!(!d.is_element_present("#nope", None).await.unwrap());
    assert!(d.page_html().await.unwrap().contains("<h1>Hello Geo</h1>"));
    assert!(d.page_text().await.unwrap().contains("Hello Geo"));
    assert_eq!(
        d.get_attribute("#next", "href", None)
            .await
            .unwrap()
            .as_deref(),
        Some("/b")
    );
    assert_eq!(d.get_attribute("#next", "nope", None).await.unwrap(), None);

    // missing element after the wait -> typed error with Python's message
    let e = d.wait_for_element("#nope", Some(0.3)).await.err().unwrap();
    assert!(matches!(&e, Error::ElementWithSelectorNotFound(s) if s == "#nope"));
    assert_eq!(e.to_string(), "Cannot find element with selector: '#nope'.");

    // screenshot -> real PNG
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shot.png");
    let written = d
        .save_screenshot(Some(path.to_str().unwrap()))
        .await
        .unwrap();
    let bytes = std::fs::read(written).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert!(bytes.len() > 500);
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn type_click_run_js_and_navigation_freshness() {
    let (base, _) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/")).await.unwrap();
    d.type_text("#name", "héllo \"quoted\" 'x'", None)
        .await
        .unwrap();
    d.click("#btn", None).await.unwrap();
    assert_eq!(
        d.get_text("#out", None).await.unwrap(),
        "clicked:héllo \"quoted\" 'x'"
    );
    assert_eq!(
        d.select("#name", None)
            .await
            .unwrap()
            .unwrap()
            .get_attribute("value")
            .await
            .unwrap()
            .as_deref(),
        Some("héllo \"quoted\" 'x'")
    );

    // run_js: return values, args with awkward characters, promises, errors
    assert_eq!(d.run_js("return 1 + 1", None).await.unwrap(), json!(2));
    let args = json!({"s": "it's \"q\" \\ \n é", "n": [1, 2]});
    assert_eq!(d.run_js("return args", Some(&args)).await.unwrap(), args);
    assert_eq!(
        d.run_js(
            "return new Promise(r => setTimeout(() => r('later'), 50))",
            None
        )
        .await
        .unwrap(),
        json!("later")
    );
    assert_eq!(
        d.run_js("return undefined", None).await.unwrap(),
        Value::Null
    );
    assert!(matches!(
        d.run_js("return (", None).await,
        Err(Error::JavascriptSyntax(_))
    ));
    assert!(matches!(
        d.run_js("return nope_undefined_var", None).await,
        Err(Error::Javascript(_))
    ));

    // freshness: a second get() must not observe the previous page (Python sleeps 0.25 s to avoid this)
    for i in 0..5 {
        let (page, want) = if i % 2 == 0 { ("a", "A") } else { ("b", "B") };
        d.get(&format!("{base}/{page}")).await.unwrap();
        assert_eq!(d.get_text("h1", None).await.unwrap(), want, "iteration {i}");
    }

    // polling wait finds an element created 700 ms later
    d.get(&format!("{base}/late")).await.unwrap();
    assert!(d.select("#late", None).await.unwrap().is_none());
    assert_eq!(
        d.get_text("#late", Some(Wait::SHORT)).await.unwrap(),
        "here"
    );
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn cookies_new_tab_referer_and_reload() {
    let (base, hits) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/cookie")).await.unwrap();
    assert_eq!(
        d.get_cookies_dict().await.unwrap().get("NID"),
        Some(&json!("abc123"))
    );
    let saved = d.get_cookies().await.unwrap();
    d.delete_cookies().await.unwrap();
    assert!(d.get_cookies().await.unwrap().is_empty());
    d.add_cookies(&saved).await.unwrap();
    assert_eq!(
        d.get_cookies_dict().await.unwrap().get("NID"),
        Some(&json!("abc123"))
    );

    d.get_via(
        &format!("{base}/ref"),
        "http://ref.example",
        GetOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        hits.referer.lock().unwrap().as_deref(),
        Some("http://ref.example/")
    );

    let first = d.tab().target_id().to_string();
    d.open_link_in_new_tab(&format!("{base}/b"), GetOptions::default())
        .await
        .unwrap();
    assert_ne!(d.tab().target_id(), first);
    assert_eq!(d.get_text("h1", None).await.unwrap(), "B");
    assert_eq!(d.tabs().await.unwrap().len(), 2);
    d.reload(None).await.unwrap();
    assert_eq!(d.get_text("h1", None).await.unwrap(), "B");

    // bypass_cloudflare is a typed Unimplemented until Phase 6c, never a fake success
    let e = d
        .get_with(
            &format!("{base}/a"),
            GetOptions {
                bypass_cloudflare: true,
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(e, Err(Error::Unimplemented(_))));
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn stealth_hygiene() {
    let (base, _) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/")).await.unwrap();
    assert_eq!(
        d.run_js("return navigator.webdriver", None).await.unwrap(),
        json!(false)
    );
    let cdc = d
        .run_js("return Object.getOwnPropertyNames(window).concat(Object.getOwnPropertyNames(document)).filter(k => k.startsWith('cdc_') || k.startsWith('$cdc_') || k.startsWith('__nightmare') || k.startsWith('__selenium'))", None)
        .await
        .unwrap();
    assert_eq!(cdc, json!([]));
    let ua = d.user_agent().await.unwrap();
    assert!(!ua.contains("Headless"), "UA still says Headless: {ua}");
    // we must not have enabled Runtime globally: an unrelated `console.debug` getter trap would fire on it
    let args = std::fs::read_to_string(format!("/proc/{}/cmdline", d.browser().pid())).unwrap();
    assert!(!args.contains("enable-automation"));
    assert!(!args.contains("remote-debugging-pipe"));
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn block_images_option() {
    let (base, hits) = spawn_server().await;
    let d = Driver::new(DriverConfig {
        block_images: true,
        ..cfg()
    })
    .await
    .unwrap();
    d.get(&format!("{base}/")).await.unwrap();
    d.sleep(0.5).await;
    assert_eq!(
        hits.img.load(Ordering::SeqCst),
        0,
        "image request was not blocked"
    );
    d.close().await;

    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/")).await.unwrap();
    d.sleep(0.5).await;
    assert!(
        hits.img.load(Ordering::SeqCst) >= 1,
        "control run should fetch the image"
    );
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn tiny_profile_keeps_cookies_between_runs() {
    let (base, _) = spawn_server().await;
    let name = format!("gc_test_tiny_{}", std::process::id());
    let c = || DriverConfig {
        profile: Some(name.clone()),
        tiny_profile: true,
        ..cfg()
    };
    let d = Driver::new(c()).await.unwrap();
    d.get(&format!("{base}/cookie")).await.unwrap();
    d.close().await;
    let d = Driver::new(c()).await.unwrap();
    d.get(&format!("{base}/a")).await.unwrap();
    assert_eq!(
        d.get_cookies_dict().await.unwrap().get("NID"),
        Some(&json!("abc123"))
    );
    d.close().await;
    let _ = std::fs::remove_dir_all(format!("profiles/{name}"));
}

#[tokio::test]
#[ignore]
async fn close_leaves_no_process_and_deletes_temp_profile() {
    let d = Driver::new(cfg()).await.unwrap();
    let pid = d.browser().pid();
    let profile = d.config().profile_directory.clone();
    assert!(profile.exists());
    assert!(pid_alive(pid));
    d.close().await;
    assert!(
        wait_gone(pid).await,
        "Chrome process group {pid} survived close()"
    );
    assert!(!profile.exists(), "temp profile not removed");
    d.close().await; // idempotent
}

#[tokio::test]
#[ignore]
async fn drop_kills_chrome() {
    let d = Driver::new(cfg()).await.unwrap();
    let pid = d.browser().pid();
    drop(d);
    assert!(
        wait_gone(pid).await,
        "Chrome process group {pid} survived drop"
    );
}

/// Ctrl-C (SIGINT) and SIGTERM must close every Chrome (CLAUDE.md: "No zombie Chrome after Ctrl-C").
#[tokio::test]
#[ignore]
async fn sigint_and_sigterm_close_chrome() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    for sig in ["INT", "TERM"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_gc_probe"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let pid: u32 = line
            .trim()
            .strip_prefix("PID ")
            .expect("probe printed pid")
            .parse()
            .unwrap();
        assert!(pid_alive(pid));
        let ok = Command::new("kill")
            .args([&format!("-{sig}"), &child.id().to_string()])
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let status = child.wait().unwrap();
        assert_eq!(
            status.code(),
            Some(130),
            "probe should exit 130 on SIG{sig}"
        );
        assert!(
            wait_gone(pid).await,
            "Chrome {pid} survived SIG{sig} to the parent"
        );
    }
}

/// Regression: the dead-profile sweep of one launch used to delete the not-yet-visible profile of another launch
/// that was starting at the same moment (parallel scrapers).
#[tokio::test]
#[ignore]
async fn concurrent_launches_never_lose_their_profile_folder() {
    let mut tasks = Vec::new();
    for _ in 0..8 {
        tasks.push(tokio::spawn(async {
            let d = Driver::new(cfg()).await.unwrap();
            let profile = d.config().profile_directory.clone();
            assert!(
                profile.exists(),
                "profile folder vanished during startup: {profile:?}"
            );
            d.get("data:text/html,<h1>ok</h1>").await.unwrap();
            assert_eq!(d.get_text("h1", None).await.unwrap(), "ok");
            // still there after the sweeps of the other launches had time to run
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert!(
                profile.exists(),
                "profile folder deleted while the browser was running"
            );
            let pid = d.browser().pid();
            d.close().await;
            pid
        }));
    }
    let mut pids = Vec::new();
    for t in tasks {
        pids.push(t.await.unwrap());
    }
    for pid in pids {
        assert!(wait_gone(pid).await, "Chrome {pid} survived close()");
    }
}
