//! Behavioural tests for the `@task` runner and the `Cache` API.
//! Cache/output/error-log directories are process-global, so tests are serialised.

use gc_core::error_logs::set_error_logs_directory;
use gc_core::{Cache, CacheMode, DontCache, Error, ErrorKind, Format, Task, TaskOutput};
use gc_utils::bt;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Env {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
}
impl Env {
    async fn new() -> Self {
        let guard = LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        Cache::set_cache_directory(&format!("{}/cache", p.display()));
        bt::set_output_directory(&format!("{}/output/", p.display()));
        set_error_logs_directory(p.join("error_logs"));
        Env { _guard: guard, dir }
    }
    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }
}

fn counter() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(0))
}

#[tokio::test]
async fn reads_cache_written_by_python() {
    let _e = Env::new().await;
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/cache_py");
    Cache::set_cache_directory(fixture.to_str().unwrap());
    let key = json!({"url": "https://x.com", "page": 2});
    assert_eq!(
        Cache::get("scrape_x", &key).await.unwrap(),
        json!({"title": "Ünï", "n": 1.5})
    );
    // a cached `null` is a hit, not a miss
    assert_eq!(
        Cache::get_optional("scrape_x", &json!("plain"))
            .await
            .unwrap(),
        Some(Value::Null)
    );
    assert!(matches!(
        Cache::get("scrape_x", &json!("nope")).await,
        Err(Error::CacheMiss(_))
    ));
}

#[tokio::test]
async fn single_item_list_and_return_first() {
    let e = Env::new().await;
    let t = Task::named("double", |n: i64| async move { Ok(json!(n * 2)) });
    assert_eq!(t.run(21).await.unwrap(), json!(42));
    assert_eq!(t.run(vec![1, 2, 3]).await.unwrap(), json!([2, 4, 6]));
    // default output: output/<fn_name>.json, indent=4
    let written = std::fs::read_to_string(e.path("output/double.json")).unwrap();
    assert_eq!(written, "[\n    2,\n    4,\n    6\n]");
}

#[tokio::test]
async fn cache_hit_skips_function_and_dont_cache_deletes() {
    let _e = Env::new().await;
    let calls = counter();
    let c = calls.clone();
    let t = Task::named("cached", move |s: String| {
        let c = c.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            if s == "skip" {
                Ok(TaskOutput::from(DontCache(json!("not stored"))))
            } else {
                Ok(TaskOutput::from(json!({ "s": s })))
            }
        }
    })
    .cache(true)
    .no_output();

    assert_eq!(t.run("a").await.unwrap(), json!({"s": "a"}));
    assert_eq!(t.run("a").await.unwrap(), json!({"s": "a"}));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "second call is a cache hit"
    );
    assert!(Cache::has("cached", &json!("a")).await.unwrap());

    // DontCache: caller gets the inner value, nothing is stored
    assert_eq!(t.run("skip").await.unwrap(), json!("not stored"));
    assert!(!Cache::has("cached", &json!("skip")).await.unwrap());
}

#[tokio::test]
async fn refresh_writes_without_reading() {
    let _e = Env::new().await;
    let calls = counter();
    let c = calls.clone();
    let t = Task::named("refresh", move |n: i64| {
        let c = c.clone();
        async move { Ok(json!(n + c.fetch_add(1, Ordering::SeqCst) as i64)) }
    })
    .no_output();
    t.clone().cache(CacheMode::Refresh).run(10).await.unwrap(); // writes 10
    let r = t.clone().cache(true).run(10).await.unwrap(); // hit
    assert_eq!(r, json!(10));
    let r = t.cache(CacheMode::Refresh).run(10).await.unwrap(); // reruns
    assert_eq!(r, json!(11));
}

#[tokio::test]
async fn retry_then_succeed_and_final_failure_returns_null() {
    let e = Env::new().await;
    let calls = counter();
    let c = calls.clone();
    let flaky = Task::named("flaky", move |_: i64| {
        let c = c.clone();
        async move {
            if c.fetch_add(1, Ordering::SeqCst) < 2 {
                Err(Error::custom("boom"))
            } else {
                Ok(json!("ok"))
            }
        }
    })
    .max_retry(3)
    .close_on_crash(true)
    .no_output();
    assert_eq!(flaky.run(1).await.unwrap(), json!("ok"));
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    let always = Task::named("always", |_: i64| async {
        Err::<Value, _>(Error::custom("nope"))
    })
    .max_retry(1)
    .close_on_crash(true)
    .no_output();
    assert_eq!(always.run(1).await.unwrap(), Value::Null);
    let logs: Vec<_> = std::fs::read_dir(e.path("error_logs")).unwrap().collect();
    assert_eq!(logs.len(), 1);
    assert!(
        std::fs::read_to_string(logs[0].as_ref().unwrap().path().join("error.log"))
            .unwrap()
            .contains("nope")
    );

    let raising = always.clone().raise_exception(true);
    assert!(matches!(raising.run(1).await, Err(Error::Custom(_))));
}

#[tokio::test]
async fn must_raise_and_not_found_skip_retries() {
    let _e = Env::new().await;
    let calls = counter();
    let c = calls.clone();
    let t = Task::named("mr", move |_: i64| {
        let c = c.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            Err::<Value, _>(Error::Value("bad".into()))
        }
    })
    .max_retry(5)
    .must_raise_exceptions([ErrorKind::Value])
    .create_error_logs(false)
    .close_on_crash(true)
    .no_output();
    assert!(matches!(t.run(1).await, Err(Error::Value(_))));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let calls2 = counter();
    let c2 = calls2.clone();
    let nf = Task::named("nf", move |_: i64| {
        let c = c2.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            Err::<Value, _>(Error::not_found(Some("https://x")))
        }
    })
    .max_retry(5)
    .close_on_crash(true)
    .no_output();
    assert!(matches!(
        nf.run(1).await,
        Err(Error::NotFound {
            raised_once: true,
            ..
        })
    ));
    assert_eq!(calls2.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn parallel_preserves_order_and_bounds_concurrency() {
    let _e = Env::new().await;
    let live = counter();
    let peak = counter();
    let (l, p) = (live.clone(), peak.clone());
    let t = Task::named("par", move |n: u64| {
        let (l, p) = (l.clone(), p.clone());
        async move {
            let now = l.fetch_add(1, Ordering::SeqCst) + 1;
            p.fetch_max(now, Ordering::SeqCst);
            // earlier items finish later: order must still be preserved
            tokio::time::sleep(Duration::from_millis(40 - n * 3)).await;
            l.fetch_sub(1, Ordering::SeqCst);
            Ok(json!(n))
        }
    })
    .parallel(3)
    .no_output();
    let r = t.run((0..10u64).collect::<Vec<_>>()).await.unwrap();
    assert_eq!(r, json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]));
    assert!(peak.load(Ordering::SeqCst) <= 3);
    assert!(peak.load(Ordering::SeqCst) >= 2, "actually ran in parallel");
}

#[tokio::test]
async fn metadata_and_formats_and_output_fn() {
    let e = Env::new().await;
    let t =
        Task::scraper_with_metadata(
            |n: i64, m: Value| async move { Ok(json!({"n": n, "m": m["k"]})) },
        )
        .name("meta")
        .metadata(json!({"k": "v"}))
        .output_formats([Format::Json, Format::Csv, Format::Excel]);
    t.run(vec![1, 2]).await.unwrap();
    for f in ["meta.json", "meta.csv", "meta.xlsx"] {
        assert!(e.path(&format!("output/{f}")).exists(), "{f}");
    }
    assert_eq!(
        std::fs::read_to_string(e.path("output/meta.csv")).unwrap(),
        "n,m\r\n1,v\r\n2,v\r\n"
    );

    let seen = Arc::new(std::sync::Mutex::new(None));
    let s = seen.clone();
    let t2 = Task::named("fnout", |n: i64| async move { Ok(json!(n)) }).output_fn(move |d, r| {
        *s.lock().unwrap() = Some((d.clone(), r.clone()));
    });
    t2.run(7).await.unwrap();
    assert_eq!(*seen.lock().unwrap(), Some((json!(7), json!(7))));
    assert!(!e.path("output/fnout.json").exists());
}

#[tokio::test]
async fn run_async_and_async_queue() {
    let e = Env::new().await;
    let t = Task::named("aq", |n: i64| async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        Ok(json!(n * 10))
    });
    let h = t.run_async(vec![1, 2]).unwrap();
    let r = h.get().await.unwrap();
    assert_eq!(r, json!([10, 20]));

    let mut q = t.clone().name("aq2").async_queue();
    q.put(vec![1, 2, 2]).unwrap();
    q.put(2).unwrap(); // dup, dropped
    q.put(3).unwrap();
    let res = q.get().await.unwrap();
    assert_eq!(res, vec![json!(10), json!(20), json!(30)]);
    assert!(
        matches!(q.put(4), Err(Error::Runtime(_))),
        "put after get is an error"
    );
    // output written once at the end, from the queue's original data
    assert!(e.path("output/aq2.json").exists());
}

#[tokio::test]
async fn cache_api_surface() {
    let _e = Env::new().await;
    for i in 0..5 {
        Cache::put("api", &json!(i), &json!({"v": i}))
            .await
            .unwrap();
    }
    assert_eq!(Cache::get_cached_items_count("api").await.unwrap(), 5);
    let keys: Vec<Value> = (3..8).map(|i| json!(i)).collect();
    assert_eq!(
        Cache::filter_items_in_cache("api", &keys).await.unwrap(),
        vec![json!(3), json!(4)]
    );
    assert_eq!(
        Cache::filter_items_not_in_cache("api", &keys)
            .await
            .unwrap()
            .len(),
        3
    );
    let items = Cache::get_items("api", Some(&keys), None).await.unwrap();
    assert_eq!(items[0], Some(json!({"v": 3})));
    assert_eq!(items[4], None);
    assert_eq!(
        Cache::get_random_items("api", Some(2)).await.unwrap().len(),
        2
    );
    assert!(Cache::get_random_items("api", Some(99)).await.is_err());

    // corrupted file: deleted on read, treated as miss
    let p = Cache::path("api", &json!(0));
    std::fs::write(&p, "{ not json").unwrap();
    assert_eq!(Cache::get_optional("api", &json!(0)).await.unwrap(), None);
    assert!(!p.exists());
    std::fs::write(Cache::path("api", &json!(1)), "").unwrap();
    assert_eq!(Cache::delete_corrupted_items("api").await.unwrap(), 1);

    // expiry
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        Cache::is_item_older_than("api", &json!(2), Duration::from_millis(5))
            .await
            .unwrap()
    );
    assert!(
        !Cache::is_item_older_than("api", &json!(2), Duration::from_secs(60))
            .await
            .unwrap()
    );
    assert!(matches!(
        Cache::is_item_older_than("api", &json!(99), Duration::ZERO).await,
        Err(Error::CacheMiss(_))
    ));

    assert_eq!(
        Cache::delete_items("api", &[json!(2), json!(3)])
            .await
            .unwrap(),
        2
    );
    Cache::clear(Some("api")).await.unwrap();
    assert_eq!(Cache::get_cached_items_count("api").await.unwrap(), 0);
}

#[tokio::test]
async fn expires_in_discards_stale_entries() {
    let _e = Env::new().await;
    let calls = counter();
    let c = calls.clone();
    let t = Task::named("exp", move |_: i64| {
        let c = c.clone();
        async move { Ok(json!(c.fetch_add(1, Ordering::SeqCst))) }
    })
    .cache(true)
    .expires_in(Duration::from_millis(50))
    .no_output();
    assert_eq!(t.run(1).await.unwrap(), json!(0));
    assert_eq!(t.run(1).await.unwrap(), json!(0));
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(t.run(1).await.unwrap(), json!(1));
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_storage_roundtrip_and_python_compatible_key() {
    use gc_core::{CacheStorage, SqliteCacheStorage};
    let e = Env::new().await;
    let db = e.path("c.db");
    let s = SqliteCacheStorage::default_table(db.to_str().unwrap()).unwrap();
    let key = json!({"u": "é"});
    assert_eq!(s.get("f", &key, None).await.unwrap(), None);
    s.put("f", &key, &json!(null)).await.unwrap();
    assert_eq!(
        s.get("f", &key, None).await.unwrap(),
        Some(Value::Null),
        "cached null is a hit"
    );
    // key is sha256(json.dumps([fn, key])) exactly like Python
    let py = std::process::Command::new("python3")
        .args(["-c", "import json,hashlib;print(hashlib.sha256(json.dumps(['f', {'u': 'é'}]).encode()).hexdigest())"])
        .output()
        .unwrap();
    let want = String::from_utf8_lossy(&py.stdout).trim().to_string();
    let conn = rusqlite_probe(&db);
    assert_eq!(conn, want);
    assert_eq!(
        s.get("f", &key, Some(Duration::from_secs(60)))
            .await
            .unwrap(),
        Some(Value::Null)
    );
    s.delete("f", &key).await.unwrap();
    assert_eq!(s.get("f", &key, None).await.unwrap(), None);
}

#[cfg(feature = "sqlite")]
fn rusqlite_probe(db: &std::path::Path) -> String {
    // read the stored key back through the sqlite3 CLI-free path: python's sqlite3 module
    let out = std::process::Command::new("python3")
        .args(["-c", "import sqlite3,sys;print(sqlite3.connect(sys.argv[1]).execute('select key from botasaurus_cache').fetchone()[0])", db.to_str().unwrap()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}
