//! The REAL `botasaurus-controls` npm package validating task input through [`NodeControls`]. Needs Node.js and network access
//! (installs the package into a scratch directory): `cargo test -p gc-server --features e2e -- --ignored`.
#![cfg(feature = "e2e")]

use gc_server::Controls;
use serde_json::json;

#[test]
#[ignore]
fn node_controls_validate_like_the_python_server() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new("npm")
            .args(args)
            .current_dir(dir.path())
            .output()
            .expect("npm is needed")
    };
    std::fs::write(
        dir.path().join("package.json"),
        r#"{"name": "scratch", "version": "1.0.0"}"#,
    )
    .unwrap();
    let i = run(&["i", "botasaurus-controls"]);
    assert!(i.status.success(), "{}", String::from_utf8_lossy(&i.stderr));

    let js = "function getInput(controls) { controls.text('q', { isRequired: true, defaultValue: 'x' }).number('n', { defaultValue: 3 }) }";
    let c = gc_server::NodeControls::start(dir.path()).expect("node + botasaurus-controls");
    // the default is filled in
    let ok = c.validate("s", js, &json!({"q": "hello"})).unwrap();
    assert!(ok.errors.is_empty(), "{:?}", ok.errors);
    assert_eq!(ok.data["q"], "hello");
    assert_eq!(ok.data["n"], 3, "{}", ok.data);
    // a required field that is missing is an error naming the field
    let bad = c.validate("s", js, &json!({"q": ""})).unwrap();
    assert!(bad.errors.contains_key("q"), "{:?}", bad);
    // a syntax error in the input js is reported, not swallowed
    assert!(c
        .validate("broken", "function getInput(", &json!({}))
        .is_err());

    // not installed → a clear error, which `Server::start` turns into the passthrough warning
    let empty = tempfile::tempdir().unwrap();
    let e = gc_server::NodeControls::start(empty.path())
        .err()
        .expect("no package here");
    assert!(e.contains("botasaurus-controls"), "{e}");
}
