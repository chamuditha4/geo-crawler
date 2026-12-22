//! Phase 6b end-to-end tests: the human mouse, keyboard, wheel, idle, hesitation and the overlay, recorded by a page
//! that logs every trusted event. Need Chrome: `cargo test --workspace --features e2e -- --ignored`
#![cfg(feature = "e2e")]

use axum::response::Html;
use axum::routing::get;
use axum::Router;
use gc_driver::{
    Driver, DriverConfig, HumanProfile, IdleStyle, ScrollStyle, TypingStyle, Wait, WindowSize,
};
use serde_json::{json, Value};

const SHORT: Option<f64> = Some(Wait::SHORT);

const REC: &str = r#"<!doctype html><body style="margin:0;height:4000px">
<button id="target" style="position:absolute;left:600px;top:300px;width:140px;height:44px">Go</button>
<button id="far" style="position:absolute;left:100px;top:700px;width:100px;height:40px">Far</button>
<input id="inp" style="position:absolute;left:100px;top:500px;width:300px">
<script>
window.ev = [];
for (const t of ['mousemove','mousedown','mouseup','click','keydown','keypress','keyup','wheel','input'])
  addEventListener(t, e => ev.push({t, x: e.clientX, y: e.clientY, sx: e.screenX, sy: e.screenY, ts: e.timeStamp, trusted: e.isTrusted,
    key: e.key, code: e.code, dy: e.deltaY, buttons: e.buttons, shift: e.shiftKey, scroll: scrollY, id: e.target && e.target.id, val: e.target && e.target.value}), true);
</script></body>"#;

const DRAG: &str = r#"<!doctype html><body style="margin:0;user-select:none">
<div id="handle" style="position:absolute;left:100px;top:100px;width:80px;height:80px;background:#369"></div>
<div id="zone" style="position:absolute;left:700px;top:400px;width:200px;height:200px;background:#963"></div>
<script>
window.ev = []; let down = false; 
const h = document.getElementById('handle');
h.addEventListener('mousedown', e => { down = true; ev.push({t:'down', id:'handle', x:e.clientX, y:e.clientY}); });
addEventListener('mousemove', e => { if (down) ev.push({t:'move', buttons:e.buttons, trusted:e.isTrusted, x:e.clientX, y:e.clientY}); });
addEventListener('mouseup', e => { if (down) ev.push({t:'up', id:e.target.id, x:e.clientX, y:e.clientY}); down = false; });
</script></body>"#;

fn read_page() -> String {
    let words = "lorem ipsum dolor sit amet consectetur ".repeat(90);
    format!("<!doctype html><body><p>{words}</p></body>")
}

async fn server() -> String {
    let app = Router::new()
        .route("/rec", get(|| async { Html(REC) }))
        .route("/drag", get(|| async { Html(DRAG) }))
        .route("/read", get(|| async { Html(read_page()) }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{a}")
}

fn cfg(profile: HumanProfile, human_mode: bool) -> DriverConfig {
    DriverConfig {
        headless: true,
        window_size: Some(WindowSize::Fixed(1280, 900)),
        human: profile,
        human_mode,
        ..DriverConfig::default()
    }
}

async fn events(d: &Driver) -> Vec<Value> {
    d.run_js("return window.ev", None)
        .await
        .unwrap()
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn of<'a>(ev: &'a [Value], t: &str) -> Vec<&'a Value> {
    ev.iter().filter(|e| e["t"] == t).collect()
}

fn dist(a: &Value, b: &Value) -> f64 {
    ((a["x"].as_f64().unwrap() - b["x"].as_f64().unwrap()).powi(2)
        + (a["y"].as_f64().unwrap() - b["y"].as_f64().unwrap()).powi(2))
    .sqrt()
}

#[tokio::test]
#[ignore]
async fn human_click_moves_along_a_curve_with_trusted_events_and_parity_control() {
    let base = server().await;
    // ---- CONTROL: parity mode `click()` is `el.click()` — no mouse events at all, and the click is untrusted.
    let d = Driver::new(cfg(HumanProfile::parity(), false))
        .await
        .unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.click("#target", SHORT).await.unwrap();
    let ev = events(&d).await;
    assert!(
        of(&ev, "mousemove").is_empty() && of(&ev, "mousedown").is_empty(),
        "{ev:?}"
    );
    assert_eq!(of(&ev, "click").len(), 1);
    assert_eq!(
        of(&ev, "click")[0]["trusted"],
        json!(false),
        "el.click() is untrusted"
    );
    d.close().await;

    // ---- human mode
    let d = Driver::new(cfg(HumanProfile::parity().with_seed(7), true))
        .await
        .unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    assert!(d.is_human_mode_enabled());
    d.click("#target", SHORT).await.unwrap();
    let ev = events(&d).await;
    let moves = of(&ev, "mousemove");
    let down = of(&ev, "mousedown");
    assert!(moves.len() > 30, "only {} moves", moves.len());
    assert_eq!(
        (down.len(), of(&ev, "mouseup").len(), of(&ev, "click").len()),
        (1, 1, 1)
    );
    assert!(
        ev.iter().all(|e| e["trusted"] == json!(true)),
        "every event must be trusted"
    );
    // lands inside the target's 20–79 % core: box is x 600..740, y 300..344
    let (x, y) = (
        down[0]["x"].as_f64().unwrap(),
        down[0]["y"].as_f64().unwrap(),
    );
    assert!(
        (600.0 + 140.0 * 0.19..=600.0 + 140.0 * 0.80).contains(&x)
            && (300.0 + 44.0 * 0.19..=300.0 + 44.0 * 0.80).contains(&y),
        "({x},{y})"
    );
    assert_eq!(of(&ev, "click")[0]["id"], "target");
    // moves come first, then press, then release
    let idx = |t: &str| ev.iter().position(|e| e["t"] == t).unwrap();
    assert!(idx("mousemove") < idx("mousedown") && idx("mousedown") < idx("mouseup"));
    // no teleports: the largest step is a small fraction of the path (origin (0,0) → ~700 px away in ≥40 points)
    let steps: Vec<f64> = moves.windows(2).map(|w| dist(w[0], w[1])).collect();
    let dup = moves
        .windows(2)
        .filter(|w| w[0]["ts"] == w[1]["ts"])
        .count();
    assert_eq!(dup, 0, "{dup} consecutive moves share a timestamp");
    let max_step = steps.iter().cloned().fold(0.0, f64::max);
    assert!(max_step < 120.0, "teleport of {max_step}px");
    // hold time between press and release is the natural 170–280 ms (plus CDP latency)
    let hold = of(&ev, "mouseup")[0]["ts"].as_f64().unwrap() - down[0]["ts"].as_f64().unwrap();
    assert!((165.0..400.0).contains(&hold), "hold {hold} ms");

    // is_jump: exactly one move straight to the target
    d.run_js("window.ev = []", None).await.unwrap();
    d.move_mouse_to_point(300.0, 650.0, true).await.unwrap();
    let ev = events(&d).await;
    let mv = of(&ev, "mousemove");
    assert_eq!(mv.len(), 1, "{mv:?}");
    assert_eq!(
        (mv[0]["x"].as_f64(), mv[0]["y"].as_f64()),
        (Some(300.0), Some(650.0))
    );
    assert_eq!(d.cursor_position().await, (300.0, 650.0));
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn same_seed_same_path_different_seed_different_path() {
    let base = server().await;
    async fn path(base: &str, seed: u64) -> Vec<(i64, i64)> {
        let d = Driver::new(cfg(HumanProfile::parity().with_seed(seed), true))
            .await
            .unwrap();
        d.get(&format!("{base}/rec")).await.unwrap();
        d.click("#target", SHORT).await.unwrap();
        let p = of(&events(&d).await, "mousemove")
            .iter()
            .map(|e| {
                (
                    e["x"].as_f64().unwrap().round() as i64,
                    e["y"].as_f64().unwrap().round() as i64,
                )
            })
            .collect();
        d.close().await;
        p
    }
    let (a, b, c) = (
        path(&base, 5).await,
        path(&base, 5).await,
        path(&base, 6).await,
    );
    assert_eq!(a, b, "a fixed seed must reproduce the exact path");
    assert_ne!(a, c, "another seed must differ");
}

#[tokio::test]
#[ignore]
async fn coordinate_methods_always_move_like_a_human_even_when_the_flag_is_off() {
    let base = server().await;
    let d = Driver::new(cfg(HumanProfile::parity(), false))
        .await
        .unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    assert!(!d.is_human_mode_enabled());
    d.move_mouse_to_point(650.0, 320.0, false).await.unwrap();
    let ev = events(&d).await;
    assert!(
        of(&ev, "mousemove").len() > 30,
        "move_mouse_to_point goes through the human cursor even with the flag off"
    );
    assert!(
        !d.is_human_mode_enabled(),
        "the flag is restored/unchanged (with_human_mode)"
    );
    // click_at_point with the flag OFF is Python's plain CDP click: one move, press, release
    d.run_js("window.ev = []", None).await.unwrap();
    d.click_at_point(650.0, 320.0, false).await.unwrap();
    let ev = events(&d).await;
    assert_eq!(
        (
            of(&ev, "mousemove").len(),
            of(&ev, "mousedown").len(),
            of(&ev, "click").len()
        ),
        (1, 1, 1)
    );
    assert_eq!(of(&ev, "click")[0]["id"], "target");
    assert_eq!(of(&ev, "click")[0]["trusted"], json!(true));
    // ... and with the flag ON it is a human click
    d.enable_human_mode();
    d.run_js("window.ev = []", None).await.unwrap();
    d.click_at_point(650.0, 320.0, false).await.unwrap();
    assert!(of(&events(&d).await, "mousemove").len() > 20);
    // mouse_press / mouse_release are raw events at the given point; press-and-hold with a release condition
    d.run_js("window.ev = []", None).await.unwrap();
    d.mouse_press(10.0, 10.0).await.unwrap();
    d.mouse_release(10.0, 10.0).await.unwrap();
    let ev = events(&d).await;
    assert_eq!(
        (of(&ev, "mousedown").len(), of(&ev, "mouseup").len()),
        (1, 1)
    );
    d.run_js("window.ev = []", None).await.unwrap();
    let polls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let p2 = polls.clone();
    let cond: gc_driver::human::ReleaseCondition = Box::new(move || {
        let p2 = p2.clone();
        Box::pin(async move { Ok(p2.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 6) })
    });
    d.mouse_press_and_hold(300.0, 650.0, Some(cond), 0.1, None)
        .await
        .unwrap();
    let ev = events(&d).await;
    let (dn, up) = (
        of(&ev, "mousedown")[0]["ts"].as_f64().unwrap(),
        of(&ev, "mouseup")[0]["ts"].as_f64().unwrap(),
    );
    assert!(
        up - dn > 550.0,
        "held until the condition became true (7 polls, 100 ms apart): {} ms",
        up - dn
    );
    assert_eq!(polls.load(std::sync::atomic::Ordering::SeqCst), 7);
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn drag_and_drop_presses_moves_with_buttons_and_releases_on_the_target() {
    let base = server().await;
    let d = Driver::new(cfg(HumanProfile::parity().with_seed(3), true))
        .await
        .unwrap();
    d.get(&format!("{base}/drag")).await.unwrap();
    let handle = d.select("#handle", SHORT).await.unwrap().unwrap();
    let zone = d.select("#zone", SHORT).await.unwrap().unwrap();
    handle.drag_and_drop_to(&zone).await.unwrap();
    let ev = events(&d).await;
    assert_eq!(of(&ev, "down").len(), 1);
    let up = of(&ev, "up");
    assert_eq!(up.len(), 1);
    assert_eq!(up[0]["id"], "zone", "released over the drop zone");
    let moves = of(&ev, "move");
    assert!(moves.len() > 30, "{}", moves.len());
    assert!(
        moves
            .iter()
            .all(|m| m["buttons"] == json!(1) && m["trusted"] == json!(true)),
        "every move while dragging reports buttons=1"
    );
    // point-based drag
    d.run_js("window.ev = []", None).await.unwrap();
    d.drag_and_drop((140.0, 140.0), (800.0, 500.0))
        .await
        .unwrap();
    let ev = events(&d).await;
    assert!(
        !of(&ev, "up").is_empty(),
        "no mouseup recorded ({} events): {:?}",
        ev.len(),
        &ev[ev.len().saturating_sub(4)..]
    );
    assert_eq!(of(&ev, "up")[0]["id"], "zone");
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn human_typing_sends_real_key_events() {
    let base = server().await;
    let text = "abcdefghijklmnopqrstuvwxyzabcdefghijkl";
    let profile = |jitter: f64, typo: f64| HumanProfile {
        typing: TypingStyle::Human {
            wpm: 200..=200,
            jitter,
            typo_rate: typo,
            think_pauses: false,
        },
        ..HumanProfile::parity().with_seed(11)
    };
    // ---- CONTROL: parity typing is instant `char` events: no keydown/keyup at all.
    let d = Driver::new(cfg(HumanProfile::parity(), true))
        .await
        .unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.type_text("#inp", "abc", SHORT).await.unwrap();
    let ev = events(&d).await;
    assert!(
        of(&ev, "keydown").is_empty() && of(&ev, "keyup").is_empty(),
        "parity typing has no key events"
    );
    assert_eq!(
        d.get_attribute("#inp", "value", None)
            .await
            .unwrap()
            .as_deref(),
        Some("abc")
    );
    d.close().await;

    // ---- human typing, jitter 0.35
    let d = Driver::new(cfg(profile(0.35, 0.0), true)).await.unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.type_text("#inp", text, SHORT).await.unwrap();
    let ev = events(&d).await;
    assert_eq!(
        d.select("#inp", None)
            .await
            .unwrap()
            .unwrap()
            .value()
            .await
            .unwrap(),
        json!(text)
    );
    let (kd, ku) = (of(&ev, "keydown"), of(&ev, "keyup"));
    assert_eq!(
        (kd.len(), ku.len()),
        (text.len(), text.len()),
        "one keydown and one keyup per character"
    );
    assert!(ev.iter().all(|e| e["trusted"] == json!(true)));
    for (i, c) in text.chars().enumerate() {
        assert_eq!(kd[i]["key"], c.to_string());
        assert_eq!(kd[i]["code"], format!("Key{}", c.to_ascii_uppercase()));
        assert!(kd[i]["ts"].as_f64().unwrap() < ku[i]["ts"].as_f64().unwrap());
    }
    // the field was focused by a real click first
    assert!(!of(&ev, "mousedown").is_empty());
    // rate: 200 wpm = 60 ms per character, key-down to key-down
    let gaps: Vec<f64> = kd
        .windows(2)
        .map(|w| w[1]["ts"].as_f64().unwrap() - w[0]["ts"].as_f64().unwrap())
        .collect();
    let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
    let sd = (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / gaps.len() as f64).sqrt();
    assert!(
        (45.0..80.0).contains(&mean),
        "mean inter-key gap {mean} ms, expected ≈ 60"
    );
    assert!(sd > 8.0, "log-normal jitter must vary the gaps (sd {sd})");
    d.close().await;

    // jitter 0 → near-metronome (control for the jitter claim)
    let d = Driver::new(cfg(profile(0.0, 0.0), true)).await.unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.type_text("#inp", text, SHORT).await.unwrap();
    let kd: Vec<f64> = of(&events(&d).await, "keydown")
        .iter()
        .map(|e| e["ts"].as_f64().unwrap())
        .collect();
    let gaps: Vec<f64> = kd.windows(2).map(|w| w[1] - w[0]).collect();
    let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
    let sd0 = (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / gaps.len() as f64).sqrt();
    assert!(sd0 < sd, "no jitter should be steadier ({sd0} vs {sd})");
    d.close().await;

    // ---- capitals and symbols use Shift; unicode falls back to insertText
    let d = Driver::new(cfg(profile(0.2, 0.0), true)).await.unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.type_text("#inp", "Hi! é", SHORT).await.unwrap();
    let ev = events(&d).await;
    assert_eq!(
        d.select("#inp", None)
            .await
            .unwrap()
            .unwrap()
            .value()
            .await
            .unwrap(),
        json!("Hi! é")
    );
    let shifts = of(&ev, "keydown")
        .into_iter()
        .filter(|e| e["key"] == "Shift")
        .count();
    assert_eq!(shifts, 2, "Shift for 'H' and '!'");
    let h = of(&ev, "keydown")
        .into_iter()
        .find(|e| e["key"] == "H")
        .unwrap();
    assert_eq!(h["shift"], json!(true));
    let i = of(&ev, "keydown")
        .into_iter()
        .find(|e| e["key"] == "i")
        .unwrap();
    assert_eq!(i["shift"], json!(false));
    d.close().await;

    // ---- typos are corrected with Backspace and the final text is still exact
    let d = Driver::new(cfg(profile(0.2, 0.5), true)).await.unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.type_text("#inp", "typingwithmistakes", SHORT)
        .await
        .unwrap();
    let ev = events(&d).await;
    assert_eq!(
        d.select("#inp", None)
            .await
            .unwrap()
            .unwrap()
            .value()
            .await
            .unwrap(),
        json!("typingwithmistakes")
    );
    let backspaces = of(&ev, "keydown")
        .iter()
        .filter(|e| e["key"] == "Backspace")
        .count();
    assert!(
        backspaces >= 2,
        "typo_rate 0.5 over 18 letters should typo repeatedly (got {backspaces})"
    );
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn wheel_scrolling_sends_bursts_of_trusted_wheel_events() {
    let base = server().await;
    let wheel = HumanProfile {
        scrolling: ScrollStyle::Wheel,
        ..HumanProfile::parity().with_seed(21)
    };
    // ---- CONTROL: JS smooth scroll sends no wheel events but scrolls.
    let d = Driver::new(cfg(HumanProfile::parity(), true))
        .await
        .unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.scroll(None, 1000, true, SHORT).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    assert!(of(&events(&d).await, "wheel").is_empty());
    assert!(
        d.run_js("return window.scrollY", None)
            .await
            .unwrap()
            .as_f64()
            .unwrap()
            > 900.0
    );
    d.close().await;

    let d = Driver::new(cfg(wheel.clone(), true)).await.unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.scroll(None, 1000, true, SHORT).await.unwrap();
    let ev = events(&d).await;
    let w = of(&ev, "wheel");
    assert!(w.len() >= 8, "{} wheel events", w.len());
    assert!(w.iter().all(|e| e["trusted"] == json!(true)));
    let net: f64 = w.iter().map(|e| e["dy"].as_f64().unwrap()).sum();
    assert_eq!(
        net, 1000.0,
        "the wheel deltas add up to exactly the requested distance"
    );
    let y = d
        .run_js("return window.scrollY", None)
        .await
        .unwrap()
        .as_f64()
        .unwrap();
    assert!((y - 1000.0).abs() <= 1.0, "scrollY {y}");
    // ticks are 60–140 px, and there are pauses between bursts (some gap ≥ 150 ms) as well as short tick gaps (≤ 100 ms)
    assert!(w
        .iter()
        .all(|e| (-90.0..=140.0).contains(&e["dy"].as_f64().unwrap())));
    let gaps: Vec<f64> = w
        .windows(2)
        .map(|p| p[1]["ts"].as_f64().unwrap() - p[0]["ts"].as_f64().unwrap())
        .collect();
    assert!(
        gaps.iter().any(|g| *g >= 150.0) && gaps.iter().any(|g| *g <= 100.0),
        "{gaps:?}"
    );
    // the cursor was placed in the page before wheeling (a wheel needs a position)
    assert!(!of(&ev, "mousemove").is_empty());
    // scroll up, then to the bottom
    d.scroll(None, -600, true, SHORT).await.unwrap();
    let y2 = d
        .run_js("return window.scrollY", None)
        .await
        .unwrap()
        .as_f64()
        .unwrap();
    assert!((y2 - 400.0).abs() <= 1.0, "{y2}");
    d.scroll_to_bottom(None, true, SHORT).await.unwrap();
    assert!(!d.can_scroll_further(None, SHORT).await.unwrap());
    d.close().await;
}

#[tokio::test]
#[ignore]
async fn idle_jitter_hesitation_reading_pause_and_overlay() {
    let base = server().await;

    // ---- idle jitter: small moves during sleep(); none without it
    let jitter = HumanProfile {
        idle: IdleStyle::Jitter,
        ..HumanProfile::parity().with_seed(4)
    };
    let d = Driver::new(cfg(jitter, true)).await.unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.move_mouse_to_point(400.0, 400.0, true).await.unwrap();
    d.run_js("window.ev = []", None).await.unwrap();
    d.sleep(8.0).await;
    let ev = events(&d).await;
    let mv = of(&ev, "mousemove");
    assert!(
        mv.len() >= 8,
        "idle jitter should have moved the mouse ({} moves)",
        mv.len()
    );
    assert!(
        mv.iter()
            .all(|m| dist(m, &json!({"x": 400.0, "y": 400.0})) < 80.0),
        "jitter stays near the cursor"
    );
    assert!(
        mv.windows(2).all(|w| dist(w[0], w[1]) < 16.0),
        "small steps only"
    );
    assert!(of(&ev, "mousedown").is_empty());
    d.close().await;
    let d = Driver::new(cfg(HumanProfile::parity(), true))
        .await
        .unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.move_mouse_to_point(400.0, 400.0, true).await.unwrap();
    d.run_js("window.ev = []", None).await.unwrap();
    d.sleep(4.0).await;
    assert!(
        of(&events(&d).await, "mousemove").is_empty(),
        "control: parity sleep never moves the mouse"
    );
    d.close().await;

    // ---- click hesitation: the mouse reaches the target, leaves it by a few px and comes back before pressing
    async fn hesitations(base: &str, on: bool) -> usize {
        let p = HumanProfile {
            click_hesitation: on,
            ..HumanProfile::parity().with_seed(77)
        };
        let d = Driver::new(cfg(p, true)).await.unwrap();
        d.get(&format!("{base}/rec")).await.unwrap();
        let mut n = 0;
        for i in 0..30 {
            d.run_js("window.ev = []", None).await.unwrap();
            let sel = if i % 2 == 0 { "#target" } else { "#far" };
            d.click(sel, SHORT).await.unwrap();
            let ev = events(&d).await;
            let moves = of(&ev, "mousemove");
            let fin = of(&ev, "mousedown")[0].clone();
            let tail: Vec<f64> = moves
                .iter()
                .rev()
                .take(16)
                .rev()
                .map(|m| dist(m, &fin))
                .collect();
            // arrived (≤ 1.5 px) and later left again (> 2.5 px): only a hesitation does that
            if let Some(first_close) = tail.iter().position(|d| *d <= 1.5) {
                if tail[first_close..].iter().any(|d| *d > 2.5) {
                    n += 1;
                }
            }
        }
        d.close().await;
        n
    }
    let (on, off) = (
        hesitations(&base, true).await,
        hesitations(&base, false).await,
    );
    assert_eq!(off, 0, "control: no hesitation without the option");
    assert!(
        (3..=22).contains(&on),
        "about 30 % of 30 clicks should hesitate, saw {on}"
    );

    // ---- reading pause scales with the page's text
    let timed = |profile: HumanProfile| {
        let base = base.clone();
        async move {
            let d = Driver::new(cfg(profile, true)).await.unwrap();
            let t = std::time::Instant::now();
            d.get(&format!("{base}/read")).await.unwrap();
            let e = t.elapsed().as_secs_f64();
            d.close().await;
            e
        }
    };
    let off = timed(HumanProfile::parity()).await;
    let on = timed(HumanProfile {
        reading_pause: true,
        ..HumanProfile::parity()
    })
    .await;
    assert!(
        on - off > 1.0,
        "reading pause should add > 1 s for ~3.5k chars (off {off:.2}s, on {on:.2}s)"
    );

    // ---- overlay: the red dot follows the pointer; delete_cursor removes it; show_cursor=false never draws it
    let mut c = cfg(HumanProfile::parity().with_seed(1), true);
    c.show_cursor = Some(true);
    let d = Driver::new(c).await.unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.move_mouse_to_point(321.0, 222.0, true).await.unwrap();
    let dot = d
        .run_js("const s = [...document.body.children].find(e => e.tagName === 'SPAN' && e.style.backgroundColor); return s ? {l: s.style.left, t: s.style.top, z: s.style.zIndex, pe: s.style.pointerEvents, w: s.style.width, pos: s.style.position} : null", None)
        .await
        .unwrap();
    assert_eq!(
        dot,
        json!({"l": "321px", "t": "222px", "z": "999999", "pe": "none", "w": "5px", "pos": "fixed"})
    );
    assert_eq!(
        d.run_js(
            "return Object.keys(window).filter(k => /marquee|dot/i.test(k)).length",
            None
        )
        .await
        .unwrap(),
        json!(0),
        "nothing is stored on window"
    );
    d.delete_cursor().await.unwrap();
    assert_eq!(d.run_js("return [...document.body.children].some(e => e.tagName === 'SPAN' && e.style.backgroundColor)", None).await.unwrap(), json!(false));
    d.close().await;
    let mut c = cfg(HumanProfile::parity().with_seed(1), true);
    c.show_cursor = Some(false);
    let d = Driver::new(c).await.unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    d.move_mouse_to_point(321.0, 222.0, true).await.unwrap();
    assert_eq!(
        d.run_js(
            "return [...document.body.children].some(e => e.tagName === 'SPAN')",
            None
        )
        .await
        .unwrap(),
        json!(false)
    );
    // headless default is "no dot"
    let d2 = Driver::new(cfg(HumanProfile::parity(), true))
        .await
        .unwrap();
    d2.get(&format!("{base}/rec")).await.unwrap();
    d2.move_mouse_to_point(5.0, 5.0, true).await.unwrap();
    assert_eq!(
        d2.run_js(
            "return [...document.body.children].some(e => e.tagName === 'SPAN')",
            None
        )
        .await
        .unwrap(),
        json!(false)
    );
    d.close().await;
    d2.close().await;
}

#[tokio::test]
#[ignore]
async fn scroll_bar_and_element_scroll_and_offscreen_targets() {
    let base = server().await;
    let d = Driver::new(cfg(HumanProfile::parity().with_seed(9), true))
        .await
        .unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    // A button far below the fold: the human click scrolls it into view first, then clicks it.
    d.run_js("const b = document.createElement('button'); b.id = 'low'; b.textContent = 'low'; b.style = 'position:absolute;left:300px;top:2500px;width:120px;height:40px'; document.body.append(b)", None).await.unwrap();
    d.click("#low", SHORT).await.unwrap();
    let ev = events(&d).await;
    assert_eq!(of(&ev, "click").len(), 1);
    assert_eq!(of(&ev, "click")[0]["id"], "low");
    assert!(
        d.run_js("return window.scrollY", None)
            .await
            .unwrap()
            .as_f64()
            .unwrap()
            > 1500.0
    );
    d.close().await;
}

/// Headful (Xvfb) so `window.screenX/Y` are not 0: do CDP-dispatched events report screen coordinates consistent with
/// the window position? Python patches `MouseEvent.prototype.screenX/Y` because they equal `clientX/Y`.
#[tokio::test]
#[ignore]
async fn screen_coordinates_of_dispatched_events_match_the_window_offset() {
    let base = server().await;
    let mut c = cfg(HumanProfile::parity().with_seed(2), true);
    c.headless = false;
    c.enable_xvfb_virtual_display = true;
    c.window_size = None;
    let d = Driver::new(c).await.unwrap();
    d.get(&format!("{base}/rec")).await.unwrap();
    let win = d
        .run_js(
            "return [window.screenX, window.screenY, window.outerHeight - window.innerHeight, (window.outerWidth - window.innerWidth) / 2]",
            None,
        )
        .await
        .unwrap();
    // RAW CDP event first (control: no patch installed yet).
    d.run_cdp_command(
        "Input.dispatchMouseEvent",
        json!({"type": "mouseMoved", "x": 200, "y": 200}),
    )
    .await
    .unwrap();
    let raw = events(&d).await;
    let raw = of(&raw, "mousemove")[0].clone();
    d.run_js("window.ev = []", None).await.unwrap();
    d.move_mouse_to_point(500.0, 400.0, true).await.unwrap();
    let human = events(&d).await;
    let human = of(&human, "mousemove")[0].clone();
    let (ox, oy) = (
        win[0].as_f64().unwrap() + win[3].as_f64().unwrap(),
        win[1].as_f64().unwrap() + win[2].as_f64().unwrap(),
    );
    assert!(
        oy > 20.0,
        "headful window has browser UI above the page (got {oy}); the test needs a real offset"
    );
    // Control: the raw CDP event is NOT offset (this is the problem the patch solves).
    assert_eq!(
        (raw["sx"].as_f64(), raw["sy"].as_f64()),
        (raw["x"].as_f64(), raw["y"].as_f64())
    );
    // After the fix: client + window position + browser UI.
    assert_eq!(
        human["sx"].as_f64(),
        Some(human["x"].as_f64().unwrap() + ox)
    );
    assert_eq!(
        human["sy"].as_f64(),
        Some(human["y"].as_f64().unwrap() + oy)
    );
    d.close().await;
}
