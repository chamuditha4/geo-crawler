//! The real `botasaurus_api` Python client (from the cloned reference) driving this server over HTTP.
//! Needs `reference/botasaurus` (see CLAUDE.md §0) and `python3` with `requests`.

mod common;

use std::path::PathBuf;

#[test]
fn the_botasaurus_api_client_works_against_this_server() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let reference = root.join("reference/botasaurus");
    assert!(
        reference.join("botasaurus_api").exists(),
        "clone the reference sources first (CLAUDE.md §0)"
    );
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_str().unwrap().to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let shared = common::oracle::server(&data)
                .unwrap()
                .start()
                .await
                .unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            axum::serve(listener, gc_server::router(shared))
                .await
                .unwrap();
        });
    });
    let port = rx.recv().unwrap();
    let out = std::process::Command::new("python3")
        .arg("-I")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/api_client.py"))
        .arg(&reference)
        .arg(format!("http://127.0.0.1:{port}"))
        .output()
        .expect("python3 is needed");
    assert!(
        out.status.success(),
        "client script failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
