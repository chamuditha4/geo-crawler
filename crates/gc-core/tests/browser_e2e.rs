//! `@browser` runner end-to-end tests (need Chrome).
//! `cargo test --workspace --features e2e -- --ignored`
#![cfg(feature = "e2e")]

use gc_core::error_logs::set_error_logs_directory;
use gc_core::{Browser, Cache, DontCache, Error, ErrorKind, ProxySource, TaskOutput};
use gc_driver::launch::live_browser_count;
use gc_driver::{Driver, DriverConfig};
use gc_utils::bt;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Env {
    _g: tokio::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
}
impl Env {
    async fn new() -> Self {
        let g = LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        Cache::set_cache_directory(&format!("{}/cache", p.display()));
        bt::set_output_directory(&format!("{}/output/", p.display()));
        set_error_logs_directory(p.join("error_logs"));
        Env { _g: g, dir }
    }
    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }
}

fn page(h1: &str) -> String {
    format!("data:text/html,<title>t</title><h1>{h1}</h1>")
}

async fn scrape_heading(driver: &Driver, url: String) -> gc_utils::Result<Value> {
    driver.get(&url).await?;
    Ok(json!({ "heading": driver.get_text("h1", Some(4.0)).await? }))
}

/// Counts launches by wrapping `Driver::new` in `create_driver`.
fn counting_factory(
    n: &Arc<AtomicUsize>,
) -> impl Fn(
    DriverConfig,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = gc_utils::Result<Driver>> + Send>>
       + Send
       + Sync
       + 'static {
    let n = n.clone();
    move |cfg| {
        n.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Driver::new(cfg).await })
    }
}

#[tokio::test]
#[ignore]
async fn readme_example_list_and_single_and_output_file() {
    let e = Env::new().await;
    let b = Browser::scraper(scrape_heading).configure(|o| o.headless(true));
    let r = b.run(vec![page("one"), page("two")]).await.unwrap();
    assert_eq!(r, json!([{"heading": "one"}, {"heading": "two"}]));
    // default output: output/<fn_name>.json
    let written = std::fs::read_to_string(e.path("output/scrape_heading.json")).unwrap();
    assert!(written.contains("\"heading\": \"one\""));
    // single value returns a single result
    assert_eq!(
        b.run(page("solo")).await.unwrap(),
        json!({"heading": "solo"})
    );
    assert_eq!(live_browser_count(), 0, "every Chrome closed after the run");
}

#[tokio::test]
#[ignore]
async fn parallel_runs_several_chromes_in_order() {
    let _e = Env::new().await;
    let live = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (l, p) = (live.clone(), peak.clone());
    let b = Browser::owned("par", move |d: Driver, n: u64| {
        let (l, p) = (l.clone(), p.clone());
        async move {
            let now = l.fetch_add(1, Ordering::SeqCst) + 1;
            p.fetch_max(now, Ordering::SeqCst);
            d.get(&format!("data:text/html,<h1>{n}</h1>")).await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let t = d.get_text("h1", None).await?;
            l.fetch_sub(1, Ordering::SeqCst);
            Ok(json!(t))
        }
    })
    .configure(|o| o.headless(true).parallel(3).no_output());
    let r = b.run((0..6u64).collect::<Vec<_>>()).await.unwrap();
    assert_eq!(r, json!(["0", "1", "2", "3", "4", "5"]));
    assert!(
        peak.load(Ordering::SeqCst) >= 2,
        "browsers actually overlapped"
    );
    assert!(peak.load(Ordering::SeqCst) <= 3);
    assert_eq!(live_browser_count(), 0);
}

#[tokio::test]
#[ignore]
async fn cache_hit_launches_no_browser_and_dont_cache() {
    let _e = Env::new().await;
    let launches = Arc::new(AtomicUsize::new(0));
    let b = Browser::scraper(scrape_heading).configure(|o| {
        o.headless(true)
            .cache(true)
            .no_output()
            .create_driver(counting_factory(&launches))
    });
    let url = page("cached");
    assert_eq!(b.run(&url).await.unwrap(), json!({"heading": "cached"}));
    assert_eq!(launches.load(Ordering::SeqCst), 1);
    assert_eq!(b.run(&url).await.unwrap(), json!({"heading": "cached"}));
    assert_eq!(
        launches.load(Ordering::SeqCst),
        1,
        "cache hit must not launch Chrome"
    );

    let b2 = Browser::owned("nocache", |d: Driver, _: String| async move {
        d.get(&page("x")).await?;
        Ok(TaskOutput::from(DontCache(json!("inner"))))
    })
    .configure(|o| o.headless(true).cache(true).no_output());
    assert_eq!(b2.run("k").await.unwrap(), json!("inner"));
    assert!(!Cache::has("nocache", &json!("k")).await.unwrap());
}

#[tokio::test]
#[ignore]
async fn retry_uses_fresh_driver_and_sets_flags() {
    let _e = Env::new().await;
    type Seen = Arc<Mutex<Vec<(u32, usize, bool, bool)>>>;
    let seen: Seen = Arc::default();
    let s = seen.clone();
    let b = Browser::owned("flaky", move |d: Driver, _: String| {
        let s = s.clone();
        async move {
            let r = &d.config().retry;
            s.lock().unwrap().push((
                d.browser().pid(),
                r.retry_attempt(),
                r.is_retry(),
                r.is_last_retry(),
            ));
            if r.retry_attempt() < 2 {
                return Err(Error::custom("boom"));
            }
            Ok(json!("ok"))
        }
    })
    .configure(|o| {
        o.headless(true)
            .max_retry(2)
            .no_output()
            .close_on_crash(true)
    });
    assert_eq!(b.run("x").await.unwrap(), json!("ok"));
    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen.iter().map(|s| (s.1, s.2, s.3)).collect::<Vec<_>>(),
        vec![(0, false, false), (1, true, false), (2, true, true)]
    );
    let pids: std::collections::HashSet<_> = seen.iter().map(|s| s.0).collect();
    assert_eq!(pids.len(), 3, "each retry gets a brand-new Chrome");
    assert_eq!(live_browser_count(), 0);
}

#[tokio::test]
#[ignore]
async fn final_failure_writes_error_logs_with_page_and_screenshot() {
    let e = Env::new().await;
    let b = Browser::owned("crashy", |d: Driver, _: String| async move {
        d.get(&page("about to fail")).await?;
        Err::<Value, _>(Error::custom("kaboom"))
    })
    .configure(|o| o.headless(true).close_on_crash(true).no_output());
    assert_eq!(b.run("in").await.unwrap(), Value::Null);
    let logs: Vec<_> = std::fs::read_dir(e.path("error_logs"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(logs.len(), 1);
    let d = logs[0].path();
    assert!(std::fs::read_to_string(d.join("error.log"))
        .unwrap()
        .contains("kaboom"));
    assert!(std::fs::read_to_string(d.join("page.html"))
        .unwrap()
        .contains("about to fail"));
    assert_eq!(
        &std::fs::read(d.join("screenshot.png")).unwrap()[..8],
        b"\x89PNG\r\n\x1a\n"
    );
    assert_eq!(live_browser_count(), 0, "driver closed after failure");

    let raising = b.configure(|o| o.raise_exception(true).create_error_logs(false));
    assert!(matches!(raising.run("in").await, Err(Error::Custom(_))));
    assert_eq!(live_browser_count(), 0);
}

#[tokio::test]
#[ignore]
async fn reuse_driver_pool_and_close() {
    let _e = Env::new().await;
    let launches = Arc::new(AtomicUsize::new(0));
    let flags: Arc<Mutex<Vec<bool>>> = Arc::default();
    let f = flags.clone();
    let b = Browser::owned("pooled", move |d: Driver, n: u32| {
        let f = f.clone();
        async move {
            f.lock().unwrap().push(d.config().retry.is_new());
            d.get(&format!("data:text/html,<h1>{n}</h1>")).await?;
            Ok(json!(d.get_text("h1", None).await?))
        }
    })
    .configure(|o| {
        o.headless(true)
            .reuse_driver(true)
            .no_output()
            .create_driver(counting_factory(&launches))
    });
    assert_eq!(
        b.run(vec![1, 2, 3, 4]).await.unwrap(),
        json!(["1", "2", "3", "4"])
    );
    assert_eq!(
        launches.load(Ordering::SeqCst),
        1,
        "one Chrome serves every item"
    );
    assert_eq!(*flags.lock().unwrap(), vec![true, false, false, false]);
    assert_eq!(b.pooled_drivers(), 1);
    assert_eq!(live_browser_count(), 1);
    b.close().await;
    assert_eq!(b.pooled_drivers(), 0);
    assert_eq!(live_browser_count(), 0);
}

#[tokio::test]
#[ignore]
async fn not_found_and_must_raise_skip_retries_and_close_driver() {
    let _e = Env::new().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let nf = Browser::owned("nf", move |_d: Driver, _: String| {
        let c = c.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            Err::<Value, _>(Error::not_found(Some("https://x")))
        }
    })
    .configure(|o| {
        o.headless(true)
            .max_retry(5)
            .no_output()
            .close_on_crash(true)
    });
    assert!(matches!(
        nf.run("a").await,
        Err(Error::NotFound {
            raised_once: true,
            ..
        })
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(live_browser_count(), 0);

    let c = calls.clone();
    let mr = Browser::owned("mr", move |_d: Driver, _: String| {
        let c = c.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            Err::<Value, _>(Error::Value("bad".into()))
        }
    })
    .configure(|o| {
        o.headless(true)
            .max_retry(5)
            .must_raise_exceptions([ErrorKind::Value])
            .create_error_logs(false)
            .no_output()
    });
    assert!(matches!(mr.run("a").await, Err(Error::Value(_))));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(live_browser_count(), 0);
}

#[tokio::test]
#[ignore]
async fn option_functions_proxy_cycle_and_driver_config() {
    let _e = Env::new().await;
    let cfgs: Arc<Mutex<Vec<DriverConfig>>> = Arc::default();
    let c = cfgs.clone();
    // The factory records the evaluated config, then launches without the (fake) proxy.
    let b = Browser::owned("opts", |d: Driver, _: String| async move {
        d.get(&page("x")).await?;
        Ok(json!(true))
    })
    .configure(move |o| {
        o.headless_fn(|d| d.as_str() != Some("headful-never"))
            .proxy(ProxySource::list(["http://p1:1", "http://p2:2"]))
            .lang_fn(|d| format!("lang-{}", d.as_str().unwrap_or("")))
            .add_arguments_fn(|d| vec![format!("--x-{}", d.as_str().unwrap_or(""))])
            .profile_fn(|_| String::new())
            .no_output()
            .create_driver(move |cfg| {
                c.lock().unwrap().push(cfg.clone());
                Box::pin(async move {
                    Driver::new(DriverConfig {
                        proxy: None,
                        profile: None,
                        lang: Some("en-US".into()),
                        ..cfg
                    })
                    .await
                })
            })
    });
    b.run(vec!["a", "b", "c"]).await.unwrap();
    let cfgs = cfgs.lock().unwrap();
    assert_eq!(
        cfgs.iter()
            .map(|c| c.proxy.clone().unwrap())
            .collect::<Vec<_>>(),
        ["http://p1:1", "http://p2:2", "http://p1:1"]
    );
    assert_eq!(cfgs[1].lang.as_deref(), Some("lang-b"));
    assert_eq!(cfgs[2].arguments, vec!["--x-c".to_string()]);
    assert!(cfgs
        .iter()
        .all(|c| c.headless && c.wait_for_complete_page_load));
}

#[tokio::test]
#[ignore]
async fn metadata_run_async_and_async_queue() {
    let e = Env::new().await;
    let b = Browser::scraper_with_metadata(meta_scraper)
        .configure(|o| o.headless(true).metadata(json!({"suffix": "!"})));
    assert_eq!(b.run(page("m")).await.unwrap(), json!("m!"));

    let h = b.run_async(vec![page("a"), page("b")]).unwrap();
    assert_eq!(h.get().await.unwrap(), json!(["a!", "b!"]));

    let mut q = b.clone().name("bq").async_queue();
    q.put(vec![page("x"), page("y")]).unwrap();
    q.put(page("x")).unwrap(); // duplicate, dropped
    q.put(page("z")).unwrap();
    assert_eq!(
        q.get().await.unwrap(),
        vec![json!("x!"), json!("y!"), json!("z!")]
    );
    assert!(matches!(q.put(page("w")), Err(Error::Runtime(_))));
    assert!(e.path("output/bq.json").exists());
    assert_eq!(live_browser_count(), 0);
}

async fn meta_scraper(driver: &Driver, url: String, meta: Value) -> gc_utils::Result<Value> {
    driver.get(&url).await?;
    Ok(json!(format!(
        "{}{}",
        driver.get_text("h1", None).await?,
        meta["suffix"].as_str().unwrap()
    )))
}
