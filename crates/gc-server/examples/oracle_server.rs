//! The Rust twin of `tests/fixtures/gen/server_oracle/oracle_server.py`.
//! `cargo run -p gc-server --example oracle_server -- <data_dir> <port>`

#[path = "../tests/common/oracle.rs"]
mod oracle;

#[tokio::main]
async fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let dir = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "/tmp/oracle_rs".into());
    let port = args.get(2).cloned().unwrap_or_else(|| "8000".into());
    oracle::server(&dir)?
        .serve(&format!("127.0.0.1:{port}"))
        .await
}
