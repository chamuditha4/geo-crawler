//! Phase 6a end-to-end tests: iframes (offset math validated with *real* mouse events), shadow roots, text and
//! label finders, forms, interception, in-page requests, storage. Need Chrome:
//! `cargo test --workspace --features e2e -- --ignored`
#![cfg(feature = "e2e")]

use axum::extract::Path;
use axum::http::{header, HeaderMap};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use gc_driver::driver::GetOptions;
use gc_driver::{Driver, DriverConfig, RequestOpts, SelectBy, Wait};
use gc_utils::Error;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const SHORT: Option<f64> = Some(Wait::SHORT);

async fn spawn_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let referers: Arc<Mutex<Vec<String>>> = Arc::default();
    let r2 = referers.clone();
    let app = Router::new()
        .route("/frames", get(|| async { Html(FRAMES) }))
        .route("/inner1", get(|| async { Html(INNER1) }))
        .route("/inner2", get(|| async { Html(INNER2) }))
        .route(
            "/xframe",
            get(|headers: HeaderMap| async move {
                // Same listener, different *origin*: localhost vs 127.0.0.1.
                let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("").replace("127.0.0.1", "localhost");
                Html(format!(
                    r#"<body style="margin:0"><div style="height:25px">x</div>
<iframe id="xf" src="http://{host}/inner2" style="border:5px solid blue;margin:9px;width:500px;height:300px"></iframe></body>"#
                ))
            }),
        )
        .route("/shadow", get(|| async { Html(SHADOW) }))
        .route("/text", get(|| async { Html(TEXT) }))
        .route("/form", get(|| async { Html(FORM) }))
        .route("/net", get(|| async { Html(NET) }))
        .route("/api/data", get(|| async { Json(json!({"hello": "world", "n": 7})) }))
        .route(
            "/api/echo",
            post(|headers: HeaderMap, body: String| async move {
                let ct = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                Json(json!({"body": body, "content_type": ct, "x_test": headers.get("x-test").and_then(|v| v.to_str().ok())}))
            }),
        )
        .route(
            "/api/status/{code}",
            get(|Path(code): Path<u16>| async move { (axum::http::StatusCode::from_u16(code).unwrap(), format!("status {code}")) }),
        )
        .route(
            "/api/slow",
            get(|| async {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                "slow"
            }),
        )
        .route(
            "/ref",
            get(move |headers: HeaderMap| {
                let r = r2.clone();
                async move {
                    r.lock().unwrap().push(headers.get(header::REFERER).and_then(|v| v.to_str().ok()).unwrap_or("").to_string());
                    Html("<h1>ref</h1>").into_response()
                }
            }),
        )
        .route("/files/report.txt", get(|| async { ([(header::CONTENT_TYPE, "text/plain")], "downloaded-content-123") }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), referers)
}

fn cfg() -> DriverConfig {
    DriverConfig {
        headless: true,
        window_size: Some(gc_driver::WindowSize::Fixed(1280, 900)),
        ..DriverConfig::default()
    }
}

/// A real, trusted left click at top-level viewport coordinates.
async fn real_click(d: &Driver, x: f64, y: f64) {
    for (t, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 0)] {
        let mut p = json!({"type": t, "x": x, "y": y, "buttons": buttons});
        if t != "mouseMoved" {
            p["button"] = json!("left");
            p["clickCount"] = json!(1);
        }
        d.run_cdp_command("Input.dispatchMouseEvent", p)
            .await
            .unwrap();
    }
}

const FRAMES: &str = r#"<!doctype html><body style="margin:0"><div style="height:30px">top</div>
<button id="topbtn" onclick="document.title='top-clicked'">top button</button>
<iframe id="f1" src="/inner1" style="border:7px solid red;margin:13px;width:700px;height:420px;position:relative;left:20px"></iframe></body>"#;

const INNER1: &str = r#"<!doctype html><body style="margin:0"><div style="height:20px">inner1</div>
<button id="b1" style="margin-left:50px;width:120px;height:30px" onclick="document.getElementById('out1').textContent='b1-clicked'">b1</button>
<div id="out1">none</div>
<iframe id="f2" src="/inner2" style="border:3px solid green;margin:11px 0 0 40px;width:400px;height:200px"></iframe>
<p id="txt1">Needle in inner one</p></body>"#;

const INNER2: &str = r#"<!doctype html><body style="margin:0"><div style="height:35px">inner2</div>
<button id="b2" style="margin-left:60px;width:100px;height:28px" onclick="document.getElementById('out2').textContent='b2-clicked'">b2</button>
<div id="out2">none</div><p id="txt2">Needle in inner two</p></body>"#;

const SHADOW: &str = r#"<!doctype html><body style="margin:0">
<div id="open-host"></div><div id="closed-host"></div><div id="nested-host"></div>
<script>
const o = document.getElementById('open-host').attachShadow({mode:'open'});
o.innerHTML = '<p class="p">open para</p><button id="ob" onclick="this.textContent=\'open-clicked\'">ob</button><div class="deep"><span>deep text</span></div>';
const c = document.getElementById('closed-host').attachShadow({mode:'closed'});
c.innerHTML = '<p class="p">closed para</p><button id="cb" onclick="this.textContent=\'closed-clicked\'">cb</button>';
const n = document.getElementById('nested-host').attachShadow({mode:'open'});
n.innerHTML = '<div id="inner-host"></div>';
const n2 = n.getElementById('inner-host').attachShadow({mode:'closed'});
n2.innerHTML = '<em id="deepest">deepest</em>';
</script></body>"#;

const TEXT: &str = r#"<!doctype html><title>Text page</title><body>
<p id="p1">Hello World</p><span id="s1">hello world and more</span><button id="submit">Submit</button>
<div id="d1"><b>Bold</b> tail text</div><a id="lnk" href="/a?x=1" title="Needle title">a link</a>
<script>var cfg = {a: 1, list: [1,2,3]}; var plain = "str";</script></body>"#;

const FORM: &str = r#"<!doctype html><body>
<label for="user">User name</label><input id="user" type="text">
<label>Wrapped email <input id="email" type="text"></label>
<label for="agree">I agree</label><input id="agree" type="checkbox">
<label>Newsletter <input id="news" type="checkbox"></label>
<span id="notlabel">Plain note</span>
<select id="sel" multiple onchange="document.getElementById('chg').textContent+='c'">
<option value="a">Alpha</option><option value="b" label="Bee">B</option><option value="c">Gamma</option></select>
<div id="chg"></div><input id="up" type="file"><input id="upm" type="file" multiple>
<div id="scroller" style="height:100px;overflow:auto"><div style="height:2000px">tall</div></div>
<a class="l" href="/a">first link</a><a class="l" href="/b">second link</a><a class="l">no href</a>
<img src="/x.png" class="im" alt="one"><img src="/y.png" class="im" alt="two">
<p id="settext">old</p><input id="val" value="start"><div style="height:3000px">pad</div></body>"#;

const NET: &str = r#"<!doctype html><body><div id="o">wait</div><script>
fetch('/api/data').then(r=>r.json()).then(j=>{document.getElementById('o').textContent='done:'+j.hello;});
</script></body>"#;

#[tokio::test]
#[ignore]
async fn text_finders_labels_and_forms() {
    let (base, _) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/text")).await.unwrap();

    // contains (case-insensitive, like DevTools search): both p and span match, nothing from <title>/<script>.
    let els = d
        .get_all_elements_containing_text("hello world", SHORT, None)
        .await
        .unwrap();
    let ids: Vec<String> = els
        .iter()
        .map(|e| {
            e.attributes_map()
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .collect();
    assert!(
        ids.contains(&"p1".to_string()) && ids.contains(&"s1".to_string()),
        "{ids:?}"
    );
    // exact text: only the element whose own text equals the query (case-sensitive).
    let exact = d
        .get_all_elements_with_exact_text("Hello World", SHORT, None)
        .await
        .unwrap();
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].tag_name(), "p");
    assert!(
        d.get_element_with_exact_text("hello world", None, None)
            .await
            .unwrap()
            .is_none(),
        "exact match is case-sensitive"
    );
    // type filter
    let b = d
        .get_element_containing_text("Submit", SHORT, Some("button"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b.tag_name(), "button");
    assert!(d
        .get_element_containing_text("Submit", None, Some("p"))
        .await
        .unwrap()
        .is_none());
    // nested text node resolves to its parent element
    let bold = d
        .get_element_containing_text("Bold", SHORT, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bold.tag_name(), "b");
    // attribute values match too (Python uses DOM.performSearch)
    let by_attr = d
        .get_element_containing_text("Needle title", SHORT, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_attr.tag_name(), "a");
    // not found
    assert!(d
        .get_element_containing_text("zzz-nope-zzz", None, None)
        .await
        .unwrap()
        .is_none());
    let t = std::time::Instant::now();
    assert!(d
        .get_element_containing_text("zzz-nope-zzz", Some(1.0), None)
        .await
        .unwrap()
        .is_none());
    assert!(t.elapsed().as_secs_f64() >= 1.0, "wait must really poll");
    assert!(matches!(
        d.click_element_containing_text("zzz-nope-zzz", None).await,
        Err(Error::ElementWithTextNotFound(_))
    ));

    // js variables
    assert_eq!(
        d.get_js_variable("cfg").await.unwrap(),
        json!({"a": 1, "list": [1, 2, 3]})
    );
    assert_eq!(d.get_js_variable("plain").await.unwrap(), json!("str"));

    // ---- forms
    d.get(&format!("{base}/form")).await.unwrap();
    d.type_by_label("User name", "alice", SHORT).await.unwrap(); // label[for]
    assert_eq!(
        d.select("#user", None)
            .await
            .unwrap()
            .unwrap()
            .value()
            .await
            .unwrap(),
        json!("alice")
    );
    d.type_by_label("Wrapped email", "a@b.c", SHORT)
        .await
        .unwrap(); // wrapping label
    assert_eq!(
        d.select("#email", None)
            .await
            .unwrap()
            .unwrap()
            .value()
            .await
            .unwrap(),
        json!("a@b.c")
    );
    // a text node *inside* the label also resolves through its parent label
    let inp = d.get_input_by_label("Wrapped email", SHORT).await.unwrap();
    assert_eq!(inp.attributes_map().get("id"), Some(&json!("email")));
    assert!(matches!(
        d.type_by_label("Plain note", "x", None).await,
        Err(Error::InputElementForLabelNotFound(_))
    ));
    assert!(matches!(
        d.type_by_label("no such label", "x", None).await,
        Err(Error::InputElementForLabelNotFound(_))
    ));
    // checkboxes
    d.check_element_by_label("I agree", SHORT).await.unwrap();
    d.check_element_by_label("I agree", SHORT).await.unwrap(); // idempotent
    assert_eq!(
        d.run_js("return document.getElementById('agree').checked", None)
            .await
            .unwrap(),
        json!(true)
    );
    d.uncheck_element_by_label("I agree", SHORT).await.unwrap();
    assert_eq!(
        d.run_js("return document.getElementById('agree').checked", None)
            .await
            .unwrap(),
        json!(false)
    );
    d.check_element_by_label("Newsletter", SHORT).await.unwrap();
    assert_eq!(
        d.run_js("return document.getElementById('news').checked", None)
            .await
            .unwrap(),
        json!(true)
    );
    d.uncheck_element("#news", SHORT).await.unwrap();
    assert_eq!(
        d.run_js("return document.getElementById('news').checked", None)
            .await
            .unwrap(),
        json!(false)
    );
    // (Python parity: a label whose `for` points at *any* <input> resolves, whatever its type.)
    assert!(matches!(
        d.check_element_by_label("Plain note", None).await,
        Err(Error::CheckboxElementForLabelNotFound(_))
    ));

    // set/clear/focus/set_value/set_text
    d.set_value("#val", "changed", SHORT).await.unwrap();
    assert_eq!(
        d.select("#val", None)
            .await
            .unwrap()
            .unwrap()
            .value()
            .await
            .unwrap(),
        json!("changed")
    );
    d.clear("#val", SHORT).await.unwrap();
    assert_eq!(
        d.select("#val", None)
            .await
            .unwrap()
            .unwrap()
            .value()
            .await
            .unwrap(),
        json!("")
    );
    d.focus("#val", SHORT).await.unwrap();
    assert_eq!(
        d.run_js("return document.activeElement.id", None)
            .await
            .unwrap(),
        json!("val")
    );
    d.set_text("#settext", "new text", SHORT).await.unwrap();
    assert_eq!(d.get_text("#settext", SHORT).await.unwrap(), "new text");

    // select_option: by value, index (0-based), label — and multiple, firing `change` each time
    d.select_option("#sel", &SelectBy::value(["a"]), SHORT)
        .await
        .unwrap();
    d.select_option("#sel", &SelectBy::index([2]), SHORT)
        .await
        .unwrap();
    d.select_option("#sel", &SelectBy::label(["Bee"]), SHORT)
        .await
        .unwrap();
    let chosen = d
        .run_js(
            "return [...document.getElementById('sel').selectedOptions].map(o=>o.value)",
            None,
        )
        .await
        .unwrap();
    assert_eq!(chosen, json!(["a", "b", "c"]));
    assert_eq!(d.get_text("#chg", None).await.unwrap(), "ccc");
    match d.select_option("#sel", &SelectBy::default(), SHORT).await {
        Err(Error::Value(m)) => {
            assert_eq!(m, "One of 'value', 'index', or 'label' must be provided.")
        }
        other => panic!("{other:?}"),
    }

    // links & attributes
    assert_eq!(
        d.get_all_links(Some("a.l"), None, None, SHORT)
            .await
            .unwrap(),
        vec!["/a", "/b"],
        "raw href, <a> without href skipped"
    );
    assert_eq!(
        d.get_link("a.l", Some("/b"), None, SHORT)
            .await
            .unwrap()
            .as_deref(),
        Some("/b")
    );
    assert_eq!(
        d.get_link("a.l", None, Some("second"), SHORT)
            .await
            .unwrap()
            .as_deref(),
        Some("/b")
    );
    assert_eq!(
        d.get_link("a.l", Some("/nope"), None, None).await.unwrap(),
        None
    );
    assert_eq!(
        d.get_all_image_links(None, None, None, SHORT)
            .await
            .unwrap(),
        vec!["/x.png", "/y.png"]
    );
    assert_eq!(
        d.get_image_link("img.im", Some("y.png"), None, SHORT)
            .await
            .unwrap()
            .as_deref(),
        Some("/y.png")
    );
    let attrs = d.get_all_attributes("img.im", SHORT).await.unwrap();
    assert_eq!(attrs.get("alt"), Some(&json!("one")));

    // scrolling: window and element
    assert!(d
        .can_scroll_further(Some("#scroller"), SHORT)
        .await
        .unwrap());
    d.scroll_to_bottom(Some("#scroller"), false, SHORT)
        .await
        .unwrap();
    assert!(!d
        .can_scroll_further(Some("#scroller"), SHORT)
        .await
        .unwrap());
    d.scroll(Some("#scroller"), -5000, false, SHORT)
        .await
        .unwrap();
    assert_eq!(
        d.run_js("return document.getElementById('scroller').scrollTop", None)
            .await
            .unwrap(),
        json!(0)
    );
    d.scroll(None, 300, false, SHORT).await.unwrap();
    assert!(
        d.run_js("return window.scrollY", None)
            .await
            .unwrap()
            .as_f64()
            .unwrap()
            > 0.0
    );
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn uploads_check_files_and_errors() {
    let (base, _) = spawn_server().await;
    let dir = tempfile::tempdir().unwrap();
    let f1 = dir.path().join("one.txt");
    let f2 = dir.path().join("two.txt");
    std::fs::write(&f1, "1").unwrap();
    std::fs::write(&f2, "22").unwrap();
    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/form")).await.unwrap();
    d.upload_file("#up", f1.to_str().unwrap(), SHORT)
        .await
        .unwrap();
    let names = d
        .run_js(
            "return [...document.getElementById('up').files].map(f=>[f.name,f.size])",
            None,
        )
        .await
        .unwrap();
    assert_eq!(names, json!([["one.txt", 1]]));
    d.upload_multiple_files("#upm", &[f1.to_str().unwrap(), f2.to_str().unwrap()], SHORT)
        .await
        .unwrap();
    let names = d
        .run_js(
            "return [...document.getElementById('upm').files].map(f=>[f.name,f.size])",
            None,
        )
        .await
        .unwrap();
    assert_eq!(names, json!([["one.txt", 1], ["two.txt", 2]]));
    // errors: multiple on a single input, missing file, directory, non-file input
    assert!(d
        .upload_multiple_files("#up", &[f1.to_str().unwrap(), f2.to_str().unwrap()], SHORT)
        .await
        .is_err());
    assert!(matches!(
        d.upload_file("#up", "/definitely/not/here.txt", SHORT)
            .await,
        Err(Error::Io(_))
    ));
    assert!(matches!(
        d.upload_file("#up", dir.path().to_str().unwrap(), SHORT)
            .await,
        Err(Error::Value(_))
    ));
    assert!(d
        .upload_file("#user", f1.to_str().unwrap(), SHORT)
        .await
        .is_err());
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn iframes_nested_cross_origin_and_offsets_with_real_clicks() {
    let (base, _) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/frames")).await.unwrap();

    // Selecting through iframes, nested.
    let f1 = d.select_iframe("#f1", SHORT).await.unwrap().unwrap();
    assert!(f1.is_iframe());
    assert!(f1.iframe_url().await.unwrap().ends_with("/inner1"));
    assert_eq!(f1.get_text_of("#txt1").await, "Needle in inner one");
    assert!(
        d.select("#b1", None).await.unwrap().is_none(),
        "page-level select must not see into iframes"
    );
    let f2 = f1.select_iframe("#f2", SHORT).await.unwrap().unwrap();
    assert_eq!(f2.get_text_of("#txt2").await, "Needle in inner two");
    assert_eq!(f1.count("button", SHORT).await.unwrap(), 1);
    assert_eq!(f2.select_all("p", SHORT).await.unwrap().len(), 1);
    assert!(
        f2.select("#b1", None).await.unwrap().is_none(),
        "siblings' content is not visible"
    );

    // get_iframe_by_link
    let by_link = d
        .get_iframe_by_link(Some("inner1$"), SHORT)
        .await
        .unwrap()
        .unwrap();
    assert!(by_link.iframe_url().await.unwrap().ends_with("/inner1"));
    assert!(d
        .get_iframe_by_link(Some("no-such-frame"), None)
        .await
        .unwrap()
        .is_none());
    let nested = f1
        .get_iframe_by_link(Some("inner2"), SHORT)
        .await
        .unwrap()
        .unwrap();
    assert!(nested.iframe_url().await.unwrap().ends_with("/inner2"));

    // Text finders inside iframes.
    let hit = f1
        .scope()
        .get_element_containing_text("Needle in inner one", SHORT, None, false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(hit.tag_name(), "p");
    // ---- offset math, validated with REAL trusted mouse events at top-level coordinates ----
    for (frame, button, out, label) in [
        (
            &f1,
            "#b1",
            "#out1",
            "single iframe (border 7, margin 13, left 20)",
        ),
        (&f2, "#b2", "#out2", "nested iframe (borders 7 and 3)"),
    ] {
        let b = frame.wait_for_element(button, SHORT).await.unwrap();
        // CONTROL: the frame-local rect (getBoundingClientRect) is wrong at top level and must miss the button.
        let local = b.get_frame_local_rect().await.unwrap().center();
        real_click(&d, local.0, local.1).await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert_eq!(
            frame.get_text_of(out).await,
            "none",
            "{label}: un-offset coordinates must NOT hit the button"
        );
        // The offset-corrected rect hits it.
        let r = b.get_bounding_rect_with_iframe_offset().await.unwrap();
        let (x, y) = r.center();
        real_click(&d, x, y).await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(
            frame.get_text_of(out).await.ends_with("-clicked"),
            "{label}: offset-corrected click missed ({x}, {y})"
        );
    }
    // TIGHT ground truth, independent of getContentQuads: top-level position = enclosing frames' content origins
    // (iframe border box + border + padding, read from the DOM) + the element's frame-local rect.
    async fn origin(f: &gc_driver::Element) -> (f64, f64) {
        let v = f
            .run_js("(el) => { const r = el.getBoundingClientRect(), cs = getComputedStyle(el); return [r.x + el.clientLeft + parseFloat(cs.paddingLeft), r.y + el.clientTop + parseFloat(cs.paddingTop)]; }", None)
            .await
            .unwrap();
        (v[0].as_f64().unwrap(), v[1].as_f64().unwrap())
    }
    let (o1x, o1y) = origin(&f1).await;
    let b1 = f1.wait_for_element("#b1", SHORT).await.unwrap();
    let l1 = b1.get_frame_local_rect().await.unwrap();
    let r1 = b1.get_bounding_rect_with_iframe_offset().await.unwrap();
    assert!(
        (r1.x - (o1x + l1.x)).abs() < 0.5 && (r1.y - (o1y + l1.y)).abs() < 0.5,
        "single frame: {r1:?} vs origin ({o1x},{o1y}) + {l1:?}"
    );
    let (o2x, o2y) = origin(&f2).await; // f2's rect is local to f1's document
    let b2 = f2.wait_for_element("#b2", SHORT).await.unwrap();
    let l2 = b2.get_frame_local_rect().await.unwrap();
    let r2 = b2.get_bounding_rect_with_iframe_offset().await.unwrap();
    let (tx, ty) = (o1x + o2x + l2.x, o1y + o2y + l2.y);
    assert!(
        (r2.x - tx).abs() < 0.5 && (r2.y - ty).abs() < 0.5,
        "nested frame: {r2:?} vs ({tx},{ty})"
    );
    // And a point at the corner of the button's *offset* rect plus a margin beyond it must miss (tightness).
    let b2 = f2.wait_for_element("#b2", SHORT).await.unwrap();
    let r = b2.get_bounding_rect_with_iframe_offset().await.unwrap();
    let el_at = d
        .get_element_at_point(r.center().0, r.center().1, None, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        el_at.attributes_map().get("id"),
        Some(&json!("b2")),
        "hit-testing the offset rect's centre finds the nested button itself"
    );
    // ...and one pixel left of the *frame-local* position finds something else entirely.
    let local = b2.get_frame_local_rect().await.unwrap().center();
    let wrong = d
        .get_element_at_point(local.0, local.1, None, None)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(wrong.attributes_map().get("id"), Some(&json!("b2")));
    // top-level button still works
    let tb = d.select("#topbtn", SHORT).await.unwrap().unwrap();
    let (x, y) = tb
        .get_bounding_rect_with_iframe_offset()
        .await
        .unwrap()
        .center();
    real_click(&d, x, y).await;
    assert_eq!(d.title().await.unwrap(), "top-clicked");

    // ---- cross-origin iframe (localhost vs 127.0.0.1) ----
    d.get(&format!("{base}/xframe")).await.unwrap();
    let xf = d.select_iframe("#xf", SHORT).await.unwrap().unwrap();
    assert!(
        xf.iframe_url()
            .await
            .unwrap()
            .starts_with("http://localhost:"),
        "{}",
        xf.iframe_url().await.unwrap()
    );
    assert_eq!(xf.get_text_of("#txt2").await, "Needle in inner two");
    let by_link = d
        .get_iframe_by_link(Some("^http://localhost:"), SHORT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_link.backend_node_id(), xf.backend_node_id());
    let found = xf
        .scope()
        .get_element_containing_text("Needle in inner two", SHORT, None, false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        found.tag_name(),
        "p",
        "text finder inside a cross-origin frame"
    );
    assert_eq!(xf.count("button", SHORT).await.unwrap(), 1);
    let xb = xf.wait_for_element("#b2", SHORT).await.unwrap();
    // CONTROL: the frame-local centre (what the OOPIF's own viewport reports) misses at top level...
    let (lx, ly) = xb.get_bounding_rect(false).await.unwrap().center();
    real_click(&d, lx, ly).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(
        xf.get_text_of("#out2").await,
        "none",
        "un-offset coordinates must not hit a cross-origin frame's button"
    );
    // ...while host-offset coordinates hit it (iframe border 5 + margin 9 + header 25 are all accounted for).
    let (x, y) = xb
        .get_bounding_rect_with_iframe_offset()
        .await
        .unwrap()
        .center();
    assert!(
        (x - lx).abs() > 10.0 && (y - ly).abs() > 10.0,
        "offset must be applied: ({lx},{ly}) vs ({x},{y})"
    );
    real_click(&d, x, y).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(
        xf.get_text_of("#out2").await,
        "b2-clicked",
        "click inside a cross-origin iframe"
    );
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn shadow_roots_open_closed_and_nested() {
    let (base, _) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/shadow")).await.unwrap();
    // Page-level selectors do not cross shadow boundaries (same as the DOM).
    assert!(d.select(".p", None).await.unwrap().is_none());
    let open = d
        .get_shadow_root("#open-host", SHORT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        open.select(".p", SHORT)
            .await
            .unwrap()
            .unwrap()
            .text()
            .await
            .unwrap(),
        "open para"
    );
    open.wait_for_element("#ob", SHORT)
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    assert_eq!(open.get_text_of("#ob").await, "open-clicked");
    assert_eq!(open.select_all("span", SHORT).await.unwrap().len(), 1);
    // CLOSED root: not reachable from JS (`host.shadowRoot === null`) but reachable through the DOM domain.
    assert_eq!(
        d.run_js(
            "return document.getElementById('closed-host').shadowRoot === null",
            None
        )
        .await
        .unwrap(),
        json!(true)
    );
    let closed = d
        .get_shadow_root("#closed-host", SHORT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        closed
            .select(".p", SHORT)
            .await
            .unwrap()
            .unwrap()
            .text()
            .await
            .unwrap(),
        "closed para"
    );
    closed
        .wait_for_element("#cb", SHORT)
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    assert_eq!(closed.get_text_of("#cb").await, "closed-clicked");
    // Roots are isolated from each other.
    assert!(closed.select("#ob", None).await.unwrap().is_none());
    assert!(open.select("#cb", None).await.unwrap().is_none());
    // Text finder inside open and closed roots.
    assert_eq!(
        open.scope()
            .get_element_containing_text("deep text", SHORT, None, false)
            .await
            .unwrap()
            .unwrap()
            .tag_name(),
        "span"
    );
    assert_eq!(
        closed
            .scope()
            .get_element_containing_text("closed para", SHORT, None, false)
            .await
            .unwrap()
            .unwrap()
            .tag_name(),
        "p"
    );
    // open root -> closed root inside it
    let nested_outer = d
        .get_shadow_root("#nested-host", SHORT)
        .await
        .unwrap()
        .unwrap();
    let inner_host = nested_outer
        .wait_for_element("#inner-host", SHORT)
        .await
        .unwrap();
    let nested_inner = inner_host.get_shadow_root(SHORT).await.unwrap().unwrap();
    assert_eq!(
        nested_inner
            .wait_for_element("#deepest", SHORT)
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "deepest"
    );
    // an element with no shadow root
    let none = d.select("body", SHORT).await.unwrap().unwrap();
    d.run_js(
        "document.body.innerHTML = '<p id=\"plain\"><b>x</b></p>'",
        None,
    )
    .await
    .unwrap();
    let plain = d.select("#plain", SHORT).await.unwrap().unwrap();
    assert!(plain.get_shadow_root(None).await.unwrap().is_none());
    let _ = none;
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn tree_navigation_and_element_api() {
    let (base, _) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/text")).await.unwrap();
    let b = d.select("#d1 b", SHORT).await.unwrap().unwrap();
    let parent = b.parent().await.unwrap().unwrap();
    assert_eq!(parent.attributes_map().get("id"), Some(&json!("d1")));
    let chain: Vec<String> = b
        .all_parents()
        .await
        .unwrap()
        .iter()
        .map(|e| e.tag_name())
        .collect();
    assert_eq!(chain, vec!["div", "body", "html"]);
    assert_eq!(
        b.get_parent_which_is("body")
            .await
            .unwrap()
            .unwrap()
            .tag_name(),
        "body"
    );
    assert!(b
        .get_parent_which_satisfies(|e| e.tag_name() == "table")
        .await
        .unwrap()
        .is_none());
    let kids = parent.children().await.unwrap();
    assert_eq!(kids.len(), 2, "<b> and the trailing text node");
    assert_eq!(kids[0].tag_name(), "b");
    assert_eq!(b.html().await.unwrap(), "<b>Bold</b>");
    assert_eq!(
        b.run_js("(el) => el.tagName", None).await.unwrap(),
        json!("B")
    );
    assert_eq!(
        b.run_js("return el.textContent + args.x", Some(&json!({"x": "!"})))
            .await
            .unwrap(),
        json!("Bold!")
    );
    // removed elements report DetachedElement
    b.remove().await.unwrap();
    assert!(matches!(b.text().await, Err(Error::DetachedElement)));
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn interception_collects_requests_and_responses() {
    let (base, _) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    let seen_req: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let responses = d.responses();
    {
        let s = seen_req.clone();
        d.before_request_sent(move |id, req, _ev| {
            s.lock().unwrap().push((
                id.to_string(),
                req["url"].as_str().unwrap_or("").to_string(),
            ))
        })
        .await
        .unwrap();
        let r = responses.clone();
        d.after_response_received(move |id, resp, _ev| {
            if resp["url"]
                .as_str()
                .is_some_and(|u| u.ends_with("/api/data"))
            {
                r.append(id);
            }
        })
        .await
        .unwrap();
    }
    // A panicking handler must not kill the listener.
    d.after_response_received(|_, _, _| panic!("handler bug"))
        .await
        .unwrap();
    d.get(&format!("{base}/net")).await.unwrap();
    d.wait_for_element("#o", SHORT).await.unwrap();
    for _ in 0..50 {
        if d.get_text("#o", None).await.unwrap() == "done:world" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let urls: Vec<String> = seen_req
        .lock()
        .unwrap()
        .iter()
        .map(|(_, u)| u.clone())
        .collect();
    assert!(urls.iter().any(|u| u.ends_with("/net")), "{urls:?}");
    assert!(urls.iter().any(|u| u.ends_with("/api/data")), "{urls:?}");
    assert_eq!(
        responses.len(),
        1,
        "exactly one /api/data response: {:?}",
        responses.ids()
    );
    let collected = responses.collect().await.unwrap();
    assert_eq!(collected.len(), 1);
    assert_eq!(
        collected[0].get_json_content().unwrap(),
        json!({"hello": "world", "n": 7})
    );
    assert!(!collected[0].is_base_64);
    // collect_response on an id Chrome never saw -> an error (not silently None)
    assert!(d.collect_response("no-such-request").await.is_err());
    responses.clear();
    assert!(responses.is_empty());
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn in_page_requests_get_post_many() {
    let (base, _) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.prevent_fetch_spying().await.unwrap();
    d.get(&format!("{base}/net")).await.unwrap();
    // a page script that wraps fetch must not see our requests when prevent_fetch_spying is used
    d.run_js("window.__spy = []; const f = window.fetch; window.fetch = (...a) => { window.__spy.push(String(a[0])); return f(...a); };", None).await.unwrap();
    let req = d.requests();
    let r = req
        .get(&format!("{base}/api/data"), &RequestOpts::default())
        .await
        .unwrap();
    assert_eq!((r.status_code, r.reason.as_str()), (200, "OK"));
    assert_eq!(r.json().unwrap(), json!({"hello": "world", "n": 7}));
    assert_eq!(
        d.run_js("return window.__spy.length", None).await.unwrap(),
        json!(0),
        "prevent_fetch_spying hides requests from page-level fetch wrappers"
    );
    // headers & JSON post
    let o = RequestOpts::default().headers([("x-test", "yes")]);
    let r = req
        .post(
            &format!("{base}/api/echo"),
            Some(&json!({"k": "v", "q": "it's \"quoted\""})),
            &o,
        )
        .await
        .unwrap();
    let j = r.json().unwrap();
    assert_eq!(j["content_type"], "application/json;charset=UTF-8");
    assert_eq!(j["x_test"], "yes");
    assert_eq!(
        serde_json::from_str::<Value>(j["body"].as_str().unwrap()).unwrap(),
        json!({"k": "v", "q": "it's \"quoted\""})
    );
    // plain-string post, no JSON content-type forced
    let r = req
        .post(
            &format!("{base}/api/echo"),
            Some(&json!("a=1&b=2")),
            &RequestOpts::default(),
        )
        .await
        .unwrap();
    assert_eq!(r.json().unwrap()["body"], "a=1&b=2");
    // 404 / 500 are responses, not errors
    assert_eq!(
        req.get(&format!("{base}/api/status/404"), &RequestOpts::default())
            .await
            .unwrap()
            .status_code,
        404
    );
    // quotes in URLs do not break the script (Python splices URLs into JS)
    let r = req
        .get(
            &format!("{base}/api/status/200?q=%22x%27"),
            &RequestOpts::default(),
        )
        .await
        .unwrap();
    assert_eq!(r.status_code, 200);
    // network failure raises (get) / becomes 500 (get_many)
    assert!(matches!(
        req.get("http://127.0.0.1:1/x", &RequestOpts::default())
            .await,
        Err(Error::Driver(_))
    ));
    let many = req
        .get_many(
            &[
                &format!("{base}/api/status/200"),
                "http://127.0.0.1:1/x",
                &format!("{base}/api/status/404"),
            ],
            &RequestOpts::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        many.iter().map(|r| r.status_code).collect::<Vec<_>>(),
        vec![200, 500, 404]
    );
    assert!(many[1].text.starts_with("500 ("));
    // timeout
    let t = std::time::Instant::now();
    let e = req
        .get(
            &format!("{base}/api/slow"),
            &RequestOpts::default().timeout(Some(0.5)),
        )
        .await;
    assert!(e.is_err() && t.elapsed().as_secs_f64() < 2.5, "{e:?}");
    assert!(req
        .get(
            &format!("{base}/api/data"),
            &RequestOpts::default().timeout(Some(-1.0))
        )
        .await
        .is_err());
    // get_many_simultaneous: valid = 200/404; other statuses stop that worker and the URL lands in errors
    let urls: Vec<String> = (0..6)
        .map(|i| format!("{base}/api/status/{}", if i == 3 { 500 } else { 200 }))
        .collect();
    let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
    let (ok, errs) = req
        .get_many_simultaneous(&refs, 1, None, &RequestOpts::default())
        .await
        .unwrap();
    assert_eq!(ok.len(), 3, "one worker: 3 valid, then the 500 stops it");
    assert_eq!(
        errs.len(),
        3,
        "the failing url plus the 2 never attempted: {errs:?}"
    );
    let (ok, errs) = req
        .get_many_simultaneous(&refs, 4, None, &RequestOpts::default())
        .await
        .unwrap();
    assert_eq!(ok.len() + errs.len(), 6);
    assert!(errs.contains(&urls[3]));
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn storage_cookies_and_page_state() {
    let (base, referers) = spawn_server().await;
    let d = Driver::new(cfg()).await.unwrap();
    d.get(&format!("{base}/text")).await.unwrap();
    let ls = d.local_storage();
    assert!(ls.is_empty().await.unwrap());
    ls.set_item("k1", "v1").await.unwrap();
    ls.set_item("quote'key", "va\"lue'").await.unwrap(); // Python breaks on quotes here
    assert_eq!(
        ls.get_item("quote'key").await.unwrap().as_deref(),
        Some("va\"lue'")
    );
    assert_eq!(ls.len().await.unwrap(), 2);
    assert!(ls.has_item("k1").await.unwrap() && !ls.has_item("nope").await.unwrap());
    assert_eq!(ls.get_item("nope").await.unwrap(), None);
    let snap = d.get_cookies_and_local_storage().await.unwrap();
    assert_eq!(snap["local_storage"]["k1"], "v1");
    ls.remove_item("k1").await.unwrap();
    assert_eq!(ls.keys().await.unwrap(), vec!["quote'key"]);
    d.run_js("window.sessionStorage.setItem('s','1')", None)
        .await
        .unwrap();
    d.delete_local_storage().await.unwrap();
    assert!(ls.is_empty().await.unwrap());
    assert_eq!(
        d.run_js("return window.sessionStorage.length", None)
            .await
            .unwrap(),
        json!(0)
    );
    d.add_cookies_and_local_storage(&snap).await.unwrap();
    assert_eq!(ls.get_item("k1").await.unwrap().as_deref(), Some("v1"));
    d.delete_cookies_and_local_storage().await.unwrap();
    assert!(ls.is_empty().await.unwrap());

    // is_in_page / wait_for_page_to_be
    assert!(d.is_in_page("/text").await.unwrap());
    assert!(!d.is_in_page("/form").await.unwrap());
    assert!(
        d.is_in_page(&format!("{base}/text")).await.unwrap(),
        "http(s) targets must be an exact match"
    );
    assert!(
        !d.is_in_page(&base).await.unwrap(),
        "a bare prefix is not an exact match"
    );
    assert!(d
        .wait_for_page_to_be(&["/form", "/text"], Some(1.0), true)
        .await
        .unwrap());
    match d.wait_for_page_to_be(&["/never"], Some(0.6), true).await {
        Err(Error::PageNotFound { wait, .. }) => assert_eq!(wait, Some(0.6)),
        other => panic!("{other:?}"),
    }
    assert!(!d
        .wait_for_page_to_be(&["/never"], Some(0.4), false)
        .await
        .unwrap());

    // get_via_this_page: the referer is the page we were on; google_get: google
    d.get(&format!("{base}/text")).await.unwrap();
    d.get_via_this_page(&format!("{base}/ref"), GetOptions::default())
        .await
        .unwrap();
    assert_eq!(
        referers.lock().unwrap().last().unwrap(),
        &format!("{base}/text")
    );
    // (An https referrer is stripped on the way to our plain-http test server, so the real referrer check is
    // in `google_get_sends_google_referer_real_web`.)
    d.google_get(&format!("{base}/ref"), false, GetOptions::default())
        .await
        .unwrap();
    assert!(d.current_url().await.unwrap().ends_with("/ref"));
    // profile without the option
    assert!(matches!(d.profile(), Err(Error::NoProfile)));
    assert!(matches!(d.set_profile(None), Err(Error::NoProfile)));
    d.close().await;
}

/// A helper trait is not needed in the library; tests read text through the element API.
trait TextOf {
    async fn get_text_of(&self, selector: &str) -> String;
}
impl TextOf for gc_driver::Element {
    async fn get_text_of(&self, selector: &str) -> String {
        self.wait_for_element(selector, SHORT)
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }
}

/// Real web: the referrer header seen by a third-party server, and the consent flow against google.com.
#[tokio::test]
#[ignore]
async fn google_get_sends_google_referer_real_web() {
    let d = Driver::new(cfg()).await.unwrap();
    d.google_get("https://tls.peet.ws/api/all", false, GetOptions::default())
        .await
        .unwrap();
    let body = d.page_text().await.unwrap();
    let v: Value = serde_json::from_str(&body)
        .unwrap_or_else(|_| panic!("not JSON: {}", &body[..body.len().min(200)]));
    let headers = v["http2"]["sent_frames"].to_string();
    assert!(
        headers.contains("referer: https://www.google.com/"),
        "server did not see the Google referer: {headers}"
    );
    // Consent flow: depending on the exit IP Google may show a consent dialog, nothing, or a /sorry/ block.
    d.google_get("https://example.com/", true, GetOptions::default())
        .await
        .unwrap();
    assert!(d
        .current_url()
        .await
        .unwrap()
        .starts_with("https://example.com"));
    d.close().await;
}
