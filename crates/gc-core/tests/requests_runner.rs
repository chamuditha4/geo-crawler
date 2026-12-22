//! The `@request` runner against a local origin and local (fake) proxies. No browser, no internet.

use gc_core::error_logs::set_error_logs_directory;
use gc_core::{Cache, Error, ErrorKind, ProxySource, Requests};
use gc_proxy::{ProxySpec, ProxyTimeline, Strategy, TimelineConfig};
use gc_request::Request;
use gc_utils::bt;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Env {
    _g: tokio::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
}
async fn env() -> Env {
    let g = LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    Cache::set_cache_directory(&format!("{}/cache", dir.path().display()));
    bt::set_output_directory(&format!("{}/output/", dir.path().display()));
    set_error_logs_directory(dir.path().join("el"));
    Env { _g: g, dir }
}

/// Origin: `/ok` -> 200, `/blocked` -> 403, `/count` -> hit counter text, `/flaky` fails the first 2 calls with 500.
async fn origin() -> (String, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let flaky = Arc::new(AtomicUsize::new(0));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let h = hits.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let (hits, flaky) = (h.clone(), flaky.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = head.split(' ').nth(1).unwrap_or("/").to_string();
                hits.fetch_add(1, Ordering::SeqCst);
                let (status, body) = match path.as_str() {
                    "/blocked" => ("403 Forbidden", "blocked".to_string()),
                    "/flaky" if flaky.fetch_add(1, Ordering::SeqCst) < 2 => {
                        ("500 Internal Server Error", "boom".into())
                    }
                    p => ("200 OK", format!("page:{p}")),
                };
                let _ = s.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            });
        }
    });
    (format!("http://127.0.0.1:{port}"), hits)
}

/// A plain-HTTP forward proxy (absolute-form requests) that counts what passes through it.
async fn fake_proxy(counter: Arc<AtomicUsize>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let c = counter.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16384];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let target = head
                    .split(' ')
                    .nth(1)
                    .unwrap_or("")
                    .strip_prefix("http://")
                    .unwrap_or("")
                    .to_string();
                let (auth, path) = target
                    .split_once('/')
                    .map(|(a, p)| (a.to_string(), format!("/{p}")))
                    .unwrap_or((target.clone(), "/".into()));
                if let Ok(mut o) = TcpStream::connect(&auth).await {
                    c.fetch_add(1, Ordering::SeqCst);
                    let rest = head.split_once("\r\n").map(|x| x.1).unwrap_or("");
                    let _ = o
                        .write_all(format!("GET {path} HTTP/1.1\r\n{rest}").as_bytes())
                        .await;
                    let _ = copy_bidirectional(&mut s, &mut o).await;
                }
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

#[tokio::test]
async fn list_in_list_out_single_in_single_out_and_output_file() {
    let e = env().await;
    let (base, _) = origin().await;
    let b = base.clone();
    let r = Requests::named("fetch_title", move |req: Request, p: String| {
        let b = b.clone();
        async move { Ok(json!(req.get(&format!("{b}{p}")).send().await?.text())) }
    })
    .parallel(4);
    assert_eq!(
        r.run(vec!["/a", "/b", "/c"]).await.unwrap(),
        json!(["page:/a", "page:/b", "page:/c"])
    );
    assert_eq!(r.run("/single").await.unwrap(), json!("page:/single"));
    assert!(
        std::fs::read_to_string(e.dir.path().join("output/fetch_title.json"))
            .unwrap()
            .contains("page:/single")
    );
}

#[tokio::test]
async fn cache_hit_sends_no_http_request_and_retry_recovers() {
    let _e = env().await;
    let (base, hits) = origin().await;
    let b = base.clone();
    let r = Requests::named("cached_fetch", move |req: Request, p: String| {
        let b = b.clone();
        async move {
            let resp = req.get(&format!("{b}{p}")).send().await?;
            resp.raise_for_status()?;
            Ok(json!(resp.text()))
        }
    })
    .cache(true)
    .no_output()
    .max_retry(3)
    .close_on_crash(true)
    .create_error_logs(false);
    // /flaky fails twice with 500 then succeeds: the runner retries (3 requests), caches the result
    assert_eq!(r.run("/flaky").await.unwrap(), json!("page:/flaky"));
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    assert_eq!(r.run("/flaky").await.unwrap(), json!("page:/flaky"));
    assert_eq!(
        hits.load(Ordering::SeqCst),
        3,
        "second call is a cache hit: no HTTP request at all"
    );
}

#[tokio::test]
async fn proxy_list_cycles_user_agent_fn_and_metadata() {
    let _e = env().await;
    let r = Requests::scraper_with_metadata(echo_identity)
        .proxy(ProxySource::list([
            "http://10.0.0.1:1",
            "http://10.0.0.2:2",
        ]))
        .user_agent_fn(|d| format!("Bot/{}", d.as_i64().unwrap_or(0)))
        .metadata(json!({"tag": "m"}))
        .no_output();
    let out = r.run(vec![1, 2, 3]).await.unwrap();
    assert_eq!(out[0]["proxy"], "http://10.0.0.1:1");
    assert_eq!(out[1]["proxy"], "http://10.0.0.2:2");
    assert_eq!(
        out[2]["proxy"], "http://10.0.0.1:1",
        "round-robin within one call"
    );
    assert_eq!(out[1]["ua"], "Bot/2");
    assert_eq!(out[0]["tag"], "m");
    // a new call restarts the cycle
    assert_eq!(
        r.run(vec![9]).await.unwrap()[0]["proxy"],
        "http://10.0.0.1:1"
    );
}

async fn echo_identity(req: Request, n: i64, meta: Value) -> gc_utils::Result<Value> {
    Ok(
        json!({"proxy": req.proxy_label(), "ua": req.user_agent_value(), "n": n, "tag": meta["tag"]}),
    )
}

#[tokio::test]
async fn parallel_is_bounded_and_ordered() {
    let _e = env().await;
    let live = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (l, p) = (live.clone(), peak.clone());
    let r = Requests::named("par", move |_req: Request, n: u64| {
        let (l, p) = (l.clone(), p.clone());
        async move {
            let now = l.fetch_add(1, Ordering::SeqCst) + 1;
            p.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(30 - n)).await;
            l.fetch_sub(1, Ordering::SeqCst);
            Ok(json!(n))
        }
    })
    .parallel(5)
    .no_output();
    assert_eq!(
        r.run((0..20u64).collect::<Vec<_>>()).await.unwrap(),
        json!((0..20).collect::<Vec<_>>())
    );
    assert!(peak.load(Ordering::SeqCst) <= 5 && peak.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn a_403_through_a_leased_proxy_bans_it_and_the_retry_uses_the_other() {
    let _e = env().await;
    let (base, _) = origin().await;
    let (c1, c2) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (p1, p2) = (fake_proxy(c1.clone()).await, fake_proxy(c2.clone()).await);
    let tl = ProxyTimeline::new(
        TimelineConfig {
            strategy: Strategy::RoundRobin,
            cooldown_on_ban: Duration::from_secs(600),
            ..Default::default()
        },
        vec![ProxySpec::new(&p1), ProxySpec::new(&p2)],
    )
    .unwrap();
    let b = base.clone();
    let used: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let u = used.clone();
    let r = Requests::named("banner", move |req: Request, _: String| {
        let (b, u) = (b.clone(), u.clone());
        async move {
            u.lock().unwrap().push(req.proxy_label().unwrap());
            // first attempt hits the "blocked" path, later attempts the good one
            let path = if u.lock().unwrap().len() == 1 {
                "/blocked"
            } else {
                "/ok"
            };
            let resp = req.get(&format!("{b}{path}")).send().await?;
            resp.raise_for_status()?;
            Ok(json!(resp.text()))
        }
    })
    .proxy(ProxySource::Timeline(tl.clone()))
    .max_retry(2)
    .close_on_crash(true)
    .create_error_logs(false)
    .no_output();
    assert_eq!(r.run("item").await.unwrap(), json!("page:/ok"));
    let used = used.lock().unwrap().clone();
    assert_eq!(used.len(), 2);
    assert_ne!(used[0], used[1], "ban -> different proxy: {used:?}");
    assert_eq!(
        (c1.load(Ordering::SeqCst), c2.load(Ordering::SeqCst)),
        (1, 1),
        "each proxy really carried one request"
    );
    let ids = tl.proxy_ids();
    let (s0, s1) = (tl.stats(&ids[0]).unwrap(), tl.stats(&ids[1]).unwrap());
    assert_eq!(
        (s0.bans, s0.in_cooldown),
        (1, true),
        "the 403 was reported as a ban by the client itself"
    );
    assert_eq!((s1.successes, s1.bans), (1, 0));
}

#[tokio::test]
async fn must_raise_ban_errors_and_use_stealth() {
    let _e = env().await;
    let r = Requests::named("mr", |_req: Request, _: String| async {
        Err::<Value, _>(Error::Value("x".into()))
    })
    .max_retry(3)
    .must_raise_exceptions([ErrorKind::Value])
    .create_error_logs(false)
    .close_on_crash(true)
    .no_output();
    assert!(matches!(r.run("a").await, Err(Error::Value(_))));
    let ok = Requests::named("st", |_req: Request, _: String| async { Ok(json!(1)) })
        .use_stealth(true)
        .no_output();
    assert_eq!(ok.run("a").await.unwrap(), json!(1));
    let q =
        Requests::named("q", |_req: Request, n: i64| async move { Ok(json!(n * 2)) }).no_output();
    let mut queue = q.async_queue();
    queue.put(vec![1, 2]).unwrap();
    queue.put(1).unwrap();
    queue.put(3).unwrap();
    assert_eq!(
        queue.get().await.unwrap(),
        vec![json!(2), json!(4), json!(6)]
    );
    assert_eq!(
        q.run_async(vec![5]).unwrap().get().await.unwrap(),
        json!([10])
    );
}
