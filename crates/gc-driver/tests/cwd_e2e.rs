//! Features that write into the current directory (`profiles.json`, `output/screenshots`, `output/downloads`).
//! One test, one temp working directory, so nothing leaks into the repo and tests cannot race on `cwd`.
#![cfg(feature = "e2e")]

use axum::http::header;
use axum::response::Html;
use axum::routing::get;
use axum::Router;
use gc_driver::{Driver, DriverConfig, Profile, Profiles, Wait};
use gc_utils::Error;
use serde_json::{json, Map, Value};

const SHORT: Option<f64> = Some(Wait::SHORT);

fn mask(s: &str) -> String {
    let re = regex::Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?").unwrap();
    re.replace_all(s, "TS").to_string()
}

#[tokio::test]
#[ignore]
async fn profiles_screenshots_and_downloads_in_a_temp_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    std::env::set_current_dir(tmp.path()).unwrap();

    // ---- profiles.json is byte-compatible with Python's (timestamps masked)
    Profiles::set_profile(
        "alice",
        json!({"name": "A", "n": 1}).as_object().unwrap().clone(),
    )
    .unwrap();
    let mut p = Profile::open("alice").unwrap();
    p.set("extra", json!({"x": [1, 2]})).unwrap();
    p.set("unicode", json!("é\u{fc}")).unwrap();
    Profiles::set_profile(
        "bob",
        json!({"created_at": "2020-01-01T00:00:00.000001", "k": "v"})
            .as_object()
            .unwrap()
            .clone(),
    )
    .unwrap();
    let mut z = Map::new();
    z.insert("z".into(), Value::Null);
    Profiles::set_profile("carol", z).unwrap();
    Profiles::delete_profile("carol").unwrap();
    let golden = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/profiles_golden.json"
    ))
    .unwrap();
    assert_eq!(
        mask(&std::fs::read_to_string("profiles.json").unwrap()),
        golden
    );
    // ordering: oldest first (bob's created_at is 2020), shuffle keeps the same set
    let ids = |v: Vec<Value>| {
        v.iter()
            .map(|x| x["profile_id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(Profiles::get_profiles(false).unwrap()),
        vec!["bob", "alice"]
    );
    let mut shuffled = ids(Profiles::get_profiles(true).unwrap());
    shuffled.sort();
    assert_eq!(shuffled, vec!["alice", "bob"]);
    assert_eq!(Profiles::get_profile("nobody").unwrap(), None);
    assert_eq!(p.get("name"), Some(&json!("A")));

    // ---- driver.profile / set_profile with a real profile name
    let app = Router::new()
        .route("/", get(|| async { Html(r#"<body style="margin:0"><div id="box" style="margin:30px;width:120px;height:80px;background:#0a0"></div><h1 id="h">Shot</h1></body>"#) }))
        .route("/files/report.txt", get(|| async { ([(header::CONTENT_TYPE, "text/plain")], "downloaded-content-123") }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let d = Driver::new(DriverConfig {
        headless: true,
        profile: Some("alice".into()),
        window_size: Some(gc_driver::WindowSize::Fixed(1000, 700)),
        ..DriverConfig::default()
    })
    .await
    .unwrap();
    assert_eq!(d.profile().unwrap().get("name"), Some(&json!("A")));
    d.set_profile(Some(json!({"name": "A2"}).as_object().unwrap().clone()))
        .unwrap();
    assert_eq!(d.profile().unwrap().get("name"), Some(&json!("A2")));
    assert_eq!(
        d.profile().unwrap().get("n"),
        None,
        "set_profile replaces, it does not merge"
    );
    d.get(&format!("{base}/")).await.unwrap();

    // ---- element screenshot: a real PNG whose size is the element's box
    let path = d
        .save_element_screenshot("#box", "box", SHORT)
        .await
        .unwrap();
    assert!(path.ends_with("output/screenshots/box.png"), "{path}");
    let png = std::fs::read(&path).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let (w, h) = (
        u32::from_be_bytes(png[16..20].try_into().unwrap()),
        u32::from_be_bytes(png[20..24].try_into().unwrap()),
    );
    assert_eq!((w, h), (120, 80), "PNG is exactly the element's box");
    assert!(matches!(
        d.save_element_screenshot("#box", "  ", SHORT).await,
        Err(Error::InvalidFilename(_))
    ));

    // ---- download_file waits for the file, content is what the server sent
    let got = d
        .download_file(&format!("{base}/files/report.txt"), Some("report.txt"))
        .await
        .unwrap();
    assert!(got.ends_with("output/downloads/report.txt"), "{got}");
    assert_eq!(
        std::fs::read_to_string(&got).unwrap(),
        "downloaded-content-123"
    );
    assert!(std::fs::read_dir("output/downloads").unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".crdownload")));

    d.set_profile(None).unwrap();
    assert_eq!(Profiles::get_profile("alice").unwrap(), None);
    d.close().await;
}
