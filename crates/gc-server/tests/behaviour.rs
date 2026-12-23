//! Executor behaviour the transcript scenario cannot cover: result cache, restart repair, abort while running, panics, rate limits.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use gc_core::TaskOutput;
use gc_server::{Passthrough, ScraperSpec, ScraperType, Server, Shared};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

async fn call(
    sh: &Arc<Shared>,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(path);
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = gc_server::router(sh.clone())
        .oneshot(b.body(body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn until(sh: &Arc<Shared>, id: i64, want: &str) -> Value {
    for _ in 0..200 {
        let (_, t) = call(sh, "GET", &format!("/api/tasks/{id}"), None).await;
        if t["status"] == want {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("task {id} never became {want}");
}

fn counting(calls: Arc<AtomicUsize>, sleep_ms: u64) -> ScraperSpec {
    ScraperSpec::new("work", ScraperType::Task, move |data, _| {
        let calls = calls.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
            if data["panic"] == json!(true) {
                panic!("boom");
            }
            Ok(TaskOutput {
                value: json!([{"v": data["q"]}]),
                dont_cache: false,
            })
        })
    })
    .input_js("x")
}

fn base(dir: &std::path::Path, spec: ScraperSpec) -> Server {
    Server::new()
        .data_dir(dir)
        .controls(Arc::new(Passthrough))
        .add_scraper(spec)
        .unwrap()
}

#[tokio::test]
async fn cached_results_skip_the_scraper_and_use_pythons_cache_file_name() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let sh = base(dir.path(), counting(calls.clone(), 0))
        .enable_cache()
        .start()
        .await
        .unwrap();
    let (_, t) = call(
        &sh,
        "POST",
        "/api/tasks/create-task-async",
        Some(json!({"data": {"q": "é", "count": 2}})),
    )
    .await;
    until(&sh, t["id"].as_i64().unwrap(), "completed").await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // python: sha256(json.dumps({'q': 'é', 'count': 2}, sort_keys=True)) — computed with the real Python
    let file = dir.path().join("task_results/cache/work-efe7d8822b1705ccd950a88ed9e90627f1361936eff7264c4d8fe16d0cf10a90.json");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "[{\"v\": \"\\u00e9\"}]"
    );
    let (_, again) = call(
        &sh,
        "POST",
        "/api/tasks/create-task-async",
        Some(json!({"data": {"count": 2, "q": "é"}})),
    )
    .await;
    assert_eq!(
        again["status"], "completed",
        "a cache hit is created completed"
    );
    assert_eq!(again["result"], json!([{"v": "é"}]));
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the scraper must not run again"
    );
}

#[tokio::test]
async fn without_the_cache_flag_every_task_runs() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let sh = base(dir.path(), counting(calls.clone(), 0))
        .start()
        .await
        .unwrap();
    for _ in 0..2 {
        let (_, t) = call(
            &sh,
            "POST",
            "/api/tasks/create-task-sync",
            Some(json!({"data": {"q": 1}})),
        )
        .await;
        assert_eq!(t["status"], "completed");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(std::fs::read_dir(dir.path().join("task_results/cache"))
        .unwrap()
        .next()
        .is_none());
}

#[tokio::test]
async fn a_panicking_scraper_fails_the_task_and_frees_its_slot() {
    let dir = tempfile::tempdir().unwrap();
    let sh = base(dir.path(), counting(Arc::new(AtomicUsize::new(0)), 0))
        .set_rate_limit(1, 1, 1)
        .start()
        .await
        .unwrap();
    let (_, bad) = call(
        &sh,
        "POST",
        "/api/tasks/create-task-async",
        Some(json!({"data": {"panic": true}})),
    )
    .await;
    let failed = until(&sh, bad["id"].as_i64().unwrap(), "failed").await;
    assert!(
        failed["result"].as_str().unwrap().contains("boom"),
        "{failed}"
    );
    let (_, ok) = call(
        &sh,
        "POST",
        "/api/tasks/create-task-async",
        Some(json!({"data": {"q": 5}})),
    )
    .await;
    until(&sh, ok["id"].as_i64().unwrap(), "completed").await;
}

#[tokio::test]
async fn the_rate_limit_caps_concurrency() {
    let dir = tempfile::tempdir().unwrap();
    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (r, p) = (running.clone(), peak.clone());
    let spec = ScraperSpec::new("work", ScraperType::Task, move |_, _| {
        let (r, p) = (r.clone(), p.clone());
        Box::pin(async move {
            let now = r.fetch_add(1, Ordering::SeqCst) + 1;
            p.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(300)).await;
            r.fetch_sub(1, Ordering::SeqCst);
            Ok(TaskOutput {
                value: json!([]),
                dont_cache: false,
            })
        })
    })
    .input_js("x");
    let sh = base(dir.path(), spec)
        .set_rate_limit(1, 1, 2)
        .start()
        .await
        .unwrap();
    let mut ids = vec![];
    for _ in 0..5 {
        let (_, t) = call(
            &sh,
            "POST",
            "/api/tasks/create-task-async",
            Some(json!({"data": {}})),
        )
        .await;
        ids.push(t["id"].as_i64().unwrap());
    }
    for id in ids {
        until(&sh, id, "completed").await;
    }
    assert_eq!(peak.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn aborting_a_running_task_keeps_it_aborted_and_drops_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let sh = base(dir.path(), counting(Arc::new(AtomicUsize::new(0)), 1500))
        .start()
        .await
        .unwrap();
    let (_, t) = call(
        &sh,
        "POST",
        "/api/tasks/create-task-async",
        Some(json!({"data": {"q": 1}})),
    )
    .await;
    let id = t["id"].as_i64().unwrap();
    until(&sh, id, "in_progress").await;
    let (s, _) = call(&sh, "PATCH", &format!("/api/tasks/{id}/abort"), None).await;
    assert_eq!(s, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(1800)).await;
    let (_, t) = call(&sh, "GET", &format!("/api/tasks/{id}"), None).await;
    assert_eq!(t["status"], "aborted");
    assert!(
        !dir.path()
            .join(format!("task_results/tasks/{id}.json"))
            .exists(),
        "an aborted task keeps no result file"
    );
}

#[tokio::test]
async fn a_restart_requeues_interrupted_tasks_and_drops_interrupted_sync_ones() {
    let dir = tempfile::tempdir().unwrap();
    {
        // a server that only accepts tasks (rate limit 0 → nothing is ever started)
        let sh = base(dir.path(), counting(Arc::new(AtomicUsize::new(0)), 0))
            .set_rate_limit(0, 0, 0)
            .start()
            .await
            .unwrap();
        call(
            &sh,
            "POST",
            "/api/tasks/create-task-async",
            Some(json!({"data": {"q": 1}})),
        )
        .await;
    }
    // mark task 1 in progress, add an in-progress sync task, like a crash would leave them
    let db = rusqlite::Connection::open(dir.path().join("db.sqlite3")).unwrap();
    db.execute(
        "UPDATE tasks SET status='in_progress', started_at='2026-01-01 00:00:00.000000' WHERE id=1",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO tasks (status, sort_id, scraper_name, scraper_type, is_all_task, is_sync, data, meta_data, result_count) VALUES ('in_progress', 5, 'work', 'task', 0, 1, '{}', '{}', 0)", []).unwrap();
    drop(db);
    let calls = Arc::new(AtomicUsize::new(0));
    let sh = base(dir.path(), counting(calls.clone(), 0))
        .start()
        .await
        .unwrap();
    let (s, _) = call(&sh, "GET", "/api/tasks/2", None).await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "the interrupted sync task is dropped"
    );
    let t = until(&sh, 1, "completed").await;
    assert_eq!(t["result"], json!([{"v": 1}]));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
