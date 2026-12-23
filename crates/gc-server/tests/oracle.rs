//! Server parity test: the REAL Python `botasaurus_server` (with a stubbed `botasaurus-controls`) was driven through
//! `tests/fixtures/gen/server_oracle/scenario.py` and its normalized transcript recorded in
//! `tests/fixtures/server_oracle_transcript.json`. The same scenario is replayed here against this server over real HTTP and
//! must produce an identical transcript (statuses, bodies, CORS headers, downloads, pagination, validation messages, ...).

mod common;

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn replaying_the_python_scenario_gives_the_recorded_transcript() {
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
    let scenario = root().join("tests/fixtures/gen/server_oracle/scenario.py");
    let out = std::process::Command::new("python3")
        .arg("-I")
        .arg(&scenario)
        .arg(format!("http://127.0.0.1:{port}"))
        .output()
        .expect("python3 is needed to replay the scenario");
    assert!(
        out.status.success(),
        "scenario failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: serde_json::Value = serde_json::from_slice(&out.stdout).expect("transcript is JSON");
    let want: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("tests/fixtures/server_oracle_transcript.json"))
            .unwrap(),
    )
    .unwrap();
    let (g, w) = (got.as_array().unwrap(), want.as_array().unwrap());
    for (i, (a, b)) in g.iter().zip(w).enumerate() {
        assert_eq!(
            a, b,
            "step {i} ({}) differs from the Python server",
            b["call"]
        );
    }
    assert_eq!(g.len(), w.len());
}
