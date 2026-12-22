//! Criterion benchmarks (CLAUDE.md §9 phase 7): cache lookups, parsing/cleaning, and HTTP request throughput.
//! Run: `cargo bench -p geocrawler`. The numbers and the Python comparison are in `BENCHMARKS.md`.
use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use geocrawler::core::Cache;
use geocrawler::prelude::*;
use geocrawler::{cl, soupify};
use std::hint::black_box;

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[allow(clippy::unnecessary_to_owned)] // each spawned task needs its own owned key
fn cache(c: &mut Criterion) {
    let rt = rt();
    let tmp = tempfile::tempdir().unwrap();
    Cache::set_cache_directory(tmp.path().to_str().unwrap());
    let key = json!({"url": "https://example.com/products?page=12", "filters": ["a", "b", "ü"], "n": 3.5});
    let value = json!({"title": "A product", "price": 12.5, "tags": ["x", "y", "z"], "rows": (0..50).map(|i| json!({"i": i, "s": "row"})).collect::<Vec<_>>()});
    rt.block_on(Cache::put("bench_fn", &key, &value)).unwrap();
    let mut g = c.benchmark_group("cache");
    g.bench_function("hash (py_json_dumps + md5)", |b| {
        b.iter(|| Cache::hash(black_box(&key)))
    });
    g.bench_function("get (hit, file)", |b| {
        b.to_async(&rt)
            .iter(|| async { Cache::get("bench_fn", black_box(&key)).await.unwrap() })
    });
    g.bench_function("has (miss)", |b| {
        b.to_async(&rt).iter(|| async {
            Cache::has("bench_fn", black_box(&json!("nope")))
                .await
                .unwrap()
        })
    });
    g.bench_function("put (small)", |b| {
        let mut i = 0u64;
        b.to_async(&rt).iter_batched(
            || {
                i += 1;
                json!({"k": i})
            },
            |k| async move { Cache::put("bench_put", &k, &json!({"v": 1})).await.unwrap() },
            BatchSize::SmallInput,
        )
    });
    g.finish();
    // 1000 existence checks in parallel, as the batch path does
    let keys: Vec<Value> = (0..1000).map(|i| json!({"item": i})).collect();
    rt.block_on(async {
        for k in keys.iter().step_by(2) {
            Cache::put("bench_many", k, &json!(1)).await.unwrap();
        }
    });
    let mut g = c.benchmark_group("cache_batch");
    g.throughput(Throughput::Elements(1000));
    g.bench_function("has x1000 (parallel, half hit)", |b| {
        b.to_async(&rt).iter(|| async {
            let mut set = tokio::task::JoinSet::new();
            for k in keys.iter().cloned() {
                set.spawn(async move { Cache::has("bench_many", &k).await.unwrap() });
            }
            let mut hits = 0;
            while let Some(r) = set.join_next().await {
                hits += r.unwrap() as usize;
            }
            hits
        })
    });
    g.finish();
}

fn parsing(c: &mut Criterion) {
    let row = r#"<div class="item"><a class="t" href="/p/1">Product one</a><span class="price">$12.50</span><p>Contact sales@example.com or call 555-0100</p></div>"#;
    let html = format!(
        "<html><head><title>List</title></head><body>{}</body></html>",
        row.repeat(500)
    );
    let mut g = c.benchmark_group("parsing");
    g.throughput(Throughput::Bytes(html.len() as u64));
    g.bench_function("soupify + select 500 items (~60 KB)", |b| {
        b.iter(|| {
            let soup = soupify(black_box(&html));
            let n = soup.select(".item .t").unwrap().len();
            let p = soup.select(".price").unwrap().len();
            n + p
        })
    });
    g.finish();
    let text = "Contact sales@example.com, support@example.org or visit https://example.com/a?b=1 and http://example.net. Prices: 12.50, 1,299 and 7.";
    let mut g = c.benchmark_group("cl");
    g.bench_function("extract_emails", |b| {
        b.iter(|| cl::extract_emails(black_box(text)))
    });
    g.bench_function("extract_links", |b| {
        b.iter(|| cl::extract_links(black_box(text)))
    });
    g.bench_function("extract_numbers_str", |b| {
        b.iter(|| cl::extract_numbers_str(black_box(text)))
    });
    g.bench_function("snakecase", |b| {
        b.iter(|| cl::snakecase(black_box("getHTTPResponse2xx Mixed-Case_and spaces"), &[]))
    });
    g.finish();
}

fn requests(c: &mut Criterion) {
    use axum::routing::get;
    let rt = rt();
    let base = rt.block_on(async {
        let body = "x".repeat(2048);
        let app = axum::Router::new().route(
            "/",
            get(move || {
                let b = body.clone();
                async move { b }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{a}/")
    });
    let req = Request::new();
    let mut g = c.benchmark_group("request");
    g.sample_size(20);
    g.bench_function("1 sequential GET (2 KB, keep-alive)", |b| {
        b.to_async(&rt)
            .iter(|| async { req.get(&base).send().await.unwrap().status_code })
    });
    g.throughput(Throughput::Elements(1000));
    g.bench_function("1000 GETs, 50 in flight", |b| {
        b.to_async(&rt).iter(|| async {
            let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(50));
            let mut set = tokio::task::JoinSet::new();
            for _ in 0..1000 {
                let (req, base, gate) = (req.clone(), base.clone(), gate.clone());
                set.spawn(async move {
                    let _p = gate.acquire().await.unwrap();
                    req.get(&base).send().await.unwrap().status_code
                });
            }
            let mut ok = 0;
            while let Some(r) = set.join_next().await {
                ok += (r.unwrap() == 200) as usize;
            }
            ok
        })
    });
    g.finish();
}

criterion_group!(benches, cache, parsing, requests);
criterion_main!(benches);
