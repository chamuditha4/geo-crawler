//! A static 2 KB HTTP server for the request benchmarks (`cargo run --release -p geocrawler --example bench_server`).
//! Prints its port; used by `benchmarks/py_bench.py` so Rust and Python hit the same server.
use axum::routing::get;

#[tokio::main]
async fn main() {
    let body = "x".repeat(2048);
    let app = axum::Router::new().route(
        "/",
        get(move || {
            let b = body.clone();
            async move { b }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    println!("{}", l.local_addr().unwrap().port());
    axum::serve(l, app).await.unwrap();
}
