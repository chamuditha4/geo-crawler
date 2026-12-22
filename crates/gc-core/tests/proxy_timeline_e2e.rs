//! Proxy Timeline + `@browser` with the REAL proxy in `GC_TEST_PROXY` (see gc-driver/tests/proxy_e2e.rs).
#![cfg(feature = "e2e")]

use gc_core::error_logs::set_error_logs_directory;
use gc_core::{Browser, Error, ProxySource, Strategy, TimelineConfig};
use gc_driver::Driver;
use gc_proxy::fetch::fetch_via;
use gc_proxy::{ProxySpec, ProxyTimeline};
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn proxy() -> String {
    std::env::var("GC_TEST_PROXY").expect("set GC_TEST_PROXY=http://user:pass@host:port")
}

async fn real_ip() -> String {
    fetch_via(None, "https://api.ipify.org", Duration::from_secs(20))
        .await
        .unwrap()
        .text()
        .trim()
        .to_string()
}

fn timeline(
    n: usize,
    strategy: Strategy,
    log: Option<std::path::PathBuf>,
    extra: impl FnOnce(&mut TimelineConfig),
) -> Arc<ProxyTimeline> {
    let mut cfg = TimelineConfig {
        strategy,
        log,
        cooldown_on_ban: Duration::from_secs(600),
        ..Default::default()
    };
    extra(&mut cfg);
    ProxyTimeline::new(cfg, (0..n).map(|_| ProxySpec::new(proxy())).collect()).unwrap()
}

/// Chrome process groups from *this* test must be gone (the process-wide counter would also see other tests).
async fn assert_all_gone(pids: &[u32]) {
    for pid in pids {
        let mut gone = false;
        for _ in 0..50 {
            // SAFETY: signal 0 only probes for existence of the group.
            if unsafe { kill(-(*pid as i32), 0) } != 0 {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(gone, "Chrome process group {pid} is still alive");
    }
}
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

fn events(log: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

async fn exit_ip(d: &Driver) -> String {
    d.get("https://api.ipify.org").await.unwrap();
    d.get_text("body", Some(4.0))
        .await
        .unwrap()
        .trim()
        .to_string()
}

#[tokio::test]
#[ignore]
async fn a_ban_makes_the_retry_use_a_different_proxy_and_everything_is_logged() {
    let tmp = tempfile::tempdir().unwrap();
    set_error_logs_directory(tmp.path().join("el"));
    let real = real_ip().await;
    let log = tmp.path().join("timeline.jsonl");
    let tl = timeline(2, Strategy::RoundRobin, Some(log.clone()), |_| {});
    let used: Arc<Mutex<Vec<String>>> = Arc::default();
    let pids: Arc<Mutex<Vec<u32>>> = Arc::default();
    let (u, pd) = (used.clone(), pids.clone());
    let b = Browser::owned("ban_demo", move |d: Driver, _: String| {
        let (u, pd) = (u.clone(), pd.clone());
        async move {
            pd.lock().unwrap().push(d.browser().pid());
            let id = d
                .proxy_session()
                .expect("leased from the timeline")
                .lease()
                .proxy_id()
                .to_string();
            u.lock().unwrap().push(id.clone());
            let ip = exit_ip(&d).await;
            if d.config().retry.retry_attempt() == 0 {
                // the site "blocked" us: Cloudflare detection is a ban signal
                return Err(Error::CloudflareDetection);
            }
            Ok(json!({"proxy_id": id, "exit_ip": ip}))
        }
    })
    .headless(true)
    .proxy(ProxySource::Timeline(tl.clone()))
    .max_retry(2)
    .close_on_crash(true)
    .create_error_logs(false)
    .no_output();

    let r = b.run("item-1").await.unwrap();
    let ids = used.lock().unwrap().clone();
    assert_eq!(ids.len(), 2, "one failed attempt + one retry: {ids:?}");
    assert_ne!(
        ids[0], ids[1],
        "the retry after a ban MUST get a different proxy"
    );
    assert_eq!(r["proxy_id"], json!(ids[1]));
    let ip: IpAddr = r["exit_ip"].as_str().unwrap().parse().unwrap();
    assert_ne!(ip.to_string(), real, "traffic did not go through the proxy");

    let s0 = tl.stats(&ids[0]).unwrap();
    assert_eq!(
        (s0.bans, s0.in_cooldown),
        (1, true),
        "banned proxy is benched"
    );
    let s1 = tl.stats(&ids[1]).unwrap();
    assert_eq!((s1.successes, s1.bans), (1, 0));
    let pids = pids.lock().unwrap().clone();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1], "the retry runs in a fresh Chrome");
    assert_all_gone(&pids).await;

    tl.flush_log();
    let ev = events(&log);
    let names: Vec<&str> = ev.iter().map(|e| e["event"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        ["lease", "ban", "cooldown_start", "lease", "success"]
    );
    assert_eq!(ev[1]["proxy_id"], json!(ids[0]));
    assert_eq!(ev[4]["proxy_id"], json!(ids[1]));
    assert!(ev
        .iter()
        .all(|e| e["scraper"] == "ban_demo" && e["item_hash"].as_str().unwrap().len() == 32));
    assert!(ev[4]["latency_ms"].as_u64().unwrap() > 0);
    println!("{}", tl.report());
    assert!(tl.report().contains(&ids[0]));
}

#[tokio::test]
#[ignore]
async fn a_ban_with_no_alternative_stops_instead_of_reusing_the_burned_proxy() {
    let tmp = tempfile::tempdir().unwrap();
    set_error_logs_directory(tmp.path().join("el"));
    let tl = timeline(1, Strategy::RoundRobin, None, |_| {});
    let pids: Arc<Mutex<Vec<u32>>> = Arc::default();
    let pd = pids.clone();
    let b = Browser::owned("solo", move |d: Driver, _: String| {
        let pd = pd.clone();
        async move {
            pd.lock().unwrap().push(d.browser().pid());
            d.get("data:text/html,x").await?;
            Err::<Value, _>(Error::CloudflareDetection)
        }
    })
    .headless(true)
    .proxy(ProxySource::Timeline(tl.clone()))
    .max_retry(3)
    .close_on_crash(true)
    .create_error_logs(false)
    .no_output();
    let e = b.run("only-item").await.unwrap_err();
    assert!(
        matches!(&e, Error::Runtime(m) if m.contains("no healthy proxy")),
        "{e:?}"
    );
    assert_eq!(
        tl.stats(&tl.proxy_ids()[0]).unwrap().uses,
        1,
        "the banned proxy was not handed out again"
    );
    let pids = pids.lock().unwrap().clone();
    assert_eq!(
        pids.len(),
        1,
        "no second browser was started for a retry that cannot get a proxy"
    );
    assert_all_gone(&pids).await;
}

#[tokio::test]
#[ignore]
async fn user_listed_errors_ban_and_other_errors_only_count_as_failures() {
    let tmp = tempfile::tempdir().unwrap();
    set_error_logs_directory(tmp.path().join("el"));
    let tl = timeline(1, Strategy::RoundRobin, None, |c| c.max_failures = 10);
    let mk = |kind: Error| {
        Browser::owned("kinds", move |_d: Driver, _: String| {
            let e = match &kind {
                Error::Value(m) => Error::Value(m.clone()),
                _ => Error::custom("plain"),
            };
            async move { Err::<Value, _>(e) }
        })
        .headless(true)
        .proxy(ProxySource::Timeline(tl.clone()))
        .close_on_crash(true)
        .create_error_logs(false)
        .no_output()
    };
    mk(Error::custom("x")).run("a").await.unwrap();
    let id = tl.proxy_ids()[0].clone();
    let s = tl.stats(&id).unwrap();
    assert_eq!((s.failures, s.bans, s.in_cooldown), (1, 0, false));
    mk(Error::Value("v".into()))
        .ban_errors([gc_core::ErrorKind::Value])
        .run("b")
        .await
        .unwrap();
    let s = tl.stats(&id).unwrap();
    assert_eq!(
        (s.failures, s.bans, s.in_cooldown),
        (1, 1, true),
        "ban_errors turns an error into a ban"
    );
}

#[tokio::test]
#[ignore]
async fn the_forwarder_rotates_upstream_mid_session_without_restarting_chrome() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("rot.jsonl");
    let tl = timeline(2, Strategy::RoundRobin, Some(log.clone()), |c| {
        c.rotate_every_n_requests = Some(3)
    });
    let session = tl.session("rot", "h").unwrap();
    let first = session.lease().proxy_id().to_string();
    let d = Driver::new(gc_driver::DriverConfig {
        headless: true,
        proxy_session: Some(session.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let pid = d.browser().pid();
    let real = real_ip().await;
    for _ in 0..4 {
        let ip = exit_ip(&d).await;
        assert_ne!(ip, real);
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    for _ in 0..40 {
        if session.rotations() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(
        session.rotations() >= 1,
        "no rotation after many connections"
    );
    assert_ne!(
        session.lease().proxy_id(),
        first,
        "lease moved to the other proxy"
    );
    assert_eq!(d.browser().pid(), pid, "Chrome was not restarted");
    assert!(
        std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "Chrome is still running after the rotation"
    );
    let ip = exit_ip(&d).await; // browsing still works after the swap
    assert_ne!(ip, real);
    session.success();
    d.close().await;
    assert_all_gone(&[pid]).await;
    tl.flush_log();
    let names: Vec<String> = events(&log)
        .iter()
        .map(|e| e["event"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"rotate".to_string()), "{names:?}");
}

#[tokio::test]
#[ignore]
async fn health_check_reports_ok_through_the_real_proxy_and_fails_a_dead_one() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("h.jsonl");
    let cfg = TimelineConfig {
        log: Some(log.clone()),
        max_failures: 1,
        cooldown_on_ban: Duration::from_secs(600),
        ..Default::default()
    };
    let tl = ProxyTimeline::new(
        cfg,
        vec![
            ProxySpec::new(proxy()),
            ProxySpec::new("http://127.0.0.1:1"),
        ],
    )
    .unwrap();
    let real = real_ip().await;
    tl.run_health_check_once("https://api.ipify.org").await;
    tl.flush_log();
    let ev = events(&log);
    let ok = ev
        .iter()
        .find(|e| e["event"] == "health_ok")
        .expect("health_ok for the real proxy");
    let ip = ok["exit_ip"].as_str().unwrap();
    assert!(ip.parse::<IpAddr>().is_ok());
    assert_ne!(ip, real);
    assert!(ok["latency_ms"].as_u64().unwrap() > 0);
    let fail = ev
        .iter()
        .find(|e| e["event"] == "health_fail")
        .expect("health_fail for the dead proxy");
    assert_eq!(fail["proxy_id"], json!(tl.proxy_ids()[1]));
    assert!(
        tl.stats(&tl.proxy_ids()[1]).unwrap().in_cooldown,
        "dead proxy benched after max_failures"
    );
    assert!(!tl.stats(&tl.proxy_ids()[0]).unwrap().in_cooldown);
    assert_eq!(
        tl.stats(&tl.proxy_ids()[0]).unwrap().exit_ip.as_deref(),
        Some(ip)
    );
}
