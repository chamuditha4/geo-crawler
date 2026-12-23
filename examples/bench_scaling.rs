//! Scaling benchmark (Rust side): wall time as the workload grows. Prints one JSON object.
//! `cargo run --release -p geocrawler --example bench_scaling -- <bench_server port>`; the Python side is `benchmarks/py_scaling.py`.
use geocrawler::prelude::*;
use geocrawler::soupify;
use std::sync::Arc;
use std::time::Instant;

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

#[tokio::main]
async fn main() {
    let port = std::env::args().nth(1).expect("port of bench_server");
    let url = format!("http://127.0.0.1:{port}/");
    let req = Request::new();
    let mut requests = vec![];
    for n in [100usize, 500, 1000, 2000, 5000] {
        let mut runs = vec![];
        for _ in 0..5 {
            let t = Instant::now();
            let gate = Arc::new(tokio::sync::Semaphore::new(50));
            let mut set = tokio::task::JoinSet::new();
            for _ in 0..n {
                let (req, url, gate) = (req.clone(), url.clone(), gate.clone());
                set.spawn(async move {
                    let _p = gate.acquire().await.unwrap();
                    req.get(&url).send().await.unwrap().status_code
                });
            }
            let mut ok = 0;
            while let Some(r) = set.join_next().await {
                ok += (r.unwrap() == 200) as usize;
            }
            assert_eq!(ok, n);
            runs.push(t.elapsed().as_secs_f64());
        }
        requests.push(json!([n, median(runs)]));
    }
    let row = r#"<div class="item"><a class="t" href="/p/1">Product one</a><span class="price">$12.50</span><p>Contact sales@example.com or call 555-0100</p></div>"#;
    let mut parse = vec![];
    for n in [100usize, 250, 500, 1000, 2000] {
        let html = format!("<html><head><title>List</title></head><body>{}</body></html>", row.repeat(n));
        let mut runs = vec![];
        for _ in 0..7 {
            let t = Instant::now();
            let soup = soupify(&html);
            let c = soup.select(".item .t").unwrap().len() + soup.select(".price").unwrap().len();
            assert_eq!(c, 2 * n);
            runs.push(t.elapsed().as_secs_f64());
        }
        parse.push(json!([n, median(runs)]));
    }
    println!("{}", json!({"requests": requests, "parse": parse}));
}
