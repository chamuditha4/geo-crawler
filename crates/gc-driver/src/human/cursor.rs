//! The human mouse. Python: `web_cursor.py` (`WebCursor`) and `web_adjuster.py` (`WebAdjuster`).
//!
//! Every event is a real, trusted `Input.dispatchMouseEvent` on the **top-level page tab**; coordinates are
//! top-level viewport coordinates (see `Element::get_bounding_rect_with_iframe_offset`).

use super::curve::{generate_curve, CurveParams, Tween};
use super::params::random_curve_parameters;
use super::timing::{natural_sleep, scroll_settle};
use super::{CursorState, HumanShared};
use crate::element::Element;
use futures_util::future::BoxFuture;
use gc_utils::Result;
use rand::Rng;
use serde_json::{json, Value};
use std::time::Duration;

/// Python: `release_condition: Callable[[], bool]` — polled until it returns `true`.
pub type ReleaseCondition = Box<dyn Fn() -> BoxFuture<'static, Result<bool>> + Send + Sync>;

/// Where to move/click: a point (top-level viewport coordinates) or an element.
#[derive(Clone, Copy)]
pub enum Target<'a> {
    Point(f64, f64),
    Element(&'a Element),
}

/// Python: `move_to(..., is_jump, relative_position, steady, is_mouse_pressed)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MoveOpts {
    /// One `mouseMoved` straight to the target.
    pub is_jump: bool,
    /// `(fx, fy)` fractions of the element's box (default: a random point in its 20–79 % core).
    pub relative_position: Option<(f64, f64)>,
    /// Python `steady=True`: tight offsets, constant distortion.
    pub steady: bool,
    /// Moves carry `button: left` (dragging).
    pub is_mouse_pressed: bool,
}

/// Python: `click(element, number_of_clicks, click_duration, skip_move, relative_position, steady)`.
#[derive(Debug, Clone, Copy)]
pub struct ClickOpts {
    pub number_of_clicks: u32,
    /// Seconds to hold; `0` = a natural 170–280 ms.
    pub click_duration: f64,
    /// Click where the mouse already is (or at the target without moving there).
    pub skip_move: bool,
    pub relative_position: Option<(f64, f64)>,
    pub steady: bool,
}

impl Default for ClickOpts {
    fn default() -> Self {
        ClickOpts {
            number_of_clicks: 1,
            click_duration: 0.0,
            skip_move: false,
            relative_position: None,
            steady: false,
        }
    }
}

// Measured on Chrome 132 (headful, Xvfb): a CDP-dispatched event reports `screenX == clientX` and
// `screenY == clientY`, while a real one reports client + window position + the browser UI (tab strip/toolbar).
// Python adds only `window.screenX/Y`; we also add the UI offset (`outerHeight - innerHeight`, half of any width
// difference) so the numbers are what a real pointer would produce. In headless all offsets are 0.
const SCREEN_FIX_JS: &str = r#"if (!HTMLMarqueeElement.prototype.NAMEt) {
    Object.defineProperty(MouseEvent.prototype, 'screenX', { get: function () { return this.clientX + window.screenX + (window.outerWidth - window.innerWidth) / 2; } });
    Object.defineProperty(MouseEvent.prototype, 'screenY', { get: function () { return this.clientY + window.screenY + (window.outerHeight - window.innerHeight); } });
    HTMLMarqueeElement.prototype.NAMEt = true;
}"#;

const DOT_JS: &str = r##"function displayRedDot(x,y) {
    let dot = HTMLMarqueeElement.prototype.NAME;
    if (!dot) {
        dot = document.createElement("span");
        dot.style.position = "fixed";
        dot.style.width = "5px";
        dot.style.height = "5px";
        dot.style.borderRadius = "50%";
        dot.style.backgroundColor = "#E7010A";
        dot.style.pointerEvents = "none";
        dot.style.zIndex = "999999";
        document.body.prepend(dot);
        HTMLMarqueeElement.prototype.NAME = dot;
    }
    dot.style.left = x + "px";
    dot.style.top = y + "px";
}
displayRedDot(XX, YY)"##;

impl HumanShared {
    // ------------------------------------------------------------------ low level events

    async fn dispatch_move(&self, x: f64, y: f64, pressed: bool) -> Result<()> {
        let mut p = json!({"type": "mouseMoved", "x": x, "y": y});
        if pressed {
            // Python sends only `button`; a real drag also reports `buttons: 1` on every move.
            p["button"] = json!("left");
            p["buttons"] = json!(1);
        }
        self.page()
            .send("Input.dispatchMouseEvent", p)
            .await
            .map(|_| ())
    }

    /// Python: `WebAdjuster.do_move`.
    async fn do_move(&self, st: &mut CursorState, x: f64, y: f64, pressed: bool) -> Result<()> {
        self.dispatch_move(x, y, pressed).await?;
        if st.show {
            self.update_dot(st, x, y).await?;
            if pressed {
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
        }
        if let Some((lo, hi)) = self.profile.event_interval_ms {
            let ms = st.rng.random_range(lo..=hi.max(lo));
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        Ok(())
    }

    /// Python: `WebCursor.update_cursor_position` — the 5 px red dot, stored on `HTMLMarqueeElement.prototype`.
    async fn update_dot(&self, st: &CursorState, x: f64, y: f64) -> Result<()> {
        let js = DOT_JS
            .replace("NAME", &st.dot_name)
            .replace("XX", &x.to_string())
            .replace("YY", &y.to_string());
        self.page().evaluate(&js, None).await.map(|_| ())
    }

    /// Python: `WebAdjuster.fix_mouse_move_cursor` — CDP-dispatched mouse events report `screenX == clientX`;
    /// patch the getters once per page. (The patched getter is not native code: see PARITY.md.)
    async fn fix_screen_xy(&self, st: &CursorState) -> Result<()> {
        self.page()
            .evaluate(&SCREEN_FIX_JS.replace("NAME", &st.dot_name), None)
            .await
            .map(|_| ())
    }

    async fn viewport(&self) -> Result<(f64, f64)> {
        let v = self
            .page()
            .evaluate(
                "return {width: document.documentElement.clientWidth || window.innerWidth || document.body.clientWidth, height: document.documentElement.clientHeight || window.innerHeight || document.body.clientHeight};",
                None,
            )
            .await?;
        Ok((
            v["width"].as_f64().unwrap_or(1280.0),
            v["height"].as_f64().unwrap_or(720.0),
        ))
    }

    // ------------------------------------------------------------------ scrolling into view

    /// Python: `scroll_to_element` — `scrollIntoView` + a 0.8–1.4 s settle when the element is not fully visible.
    async fn scroll_to_element(&self, st: &mut CursorState, el: &Element) -> Result<()> {
        let visible = el
            .run_js(
                "(element)=>{ var rect = element.getBoundingClientRect(); return (rect.top >= 0 && rect.left >= 0 && rect.bottom <= (window.innerHeight || document.documentElement.clientHeight) && rect.right <= (window.innerWidth || document.documentElement.clientWidth)); }",
                None,
            )
            .await?;
        if visible != Value::Bool(true) {
            el.scroll_into_view().await?;
            tokio::time::sleep(scroll_settle(&mut st.rng)).await;
        }
        Ok(())
    }

    /// Python: `scroll_into_view_of_element` — for a point, the element under it is scrolled to (never for an
    /// iframe; any failure is ignored).
    async fn scroll_target_into_view(&self, st: &mut CursorState, t: Target<'_>) -> Result<()> {
        match t {
            Target::Element(el) => self.scroll_to_element(st, el).await,
            Target::Point(x, y) => {
                if let Ok(Some(el)) = self.page().element_at_point_once(x, y).await {
                    if el.is_iframe() {
                        return Ok(());
                    }
                    let _ = self.scroll_to_element(st, &el).await;
                }
                Ok(())
            }
        }
    }

    // ------------------------------------------------------------------ moving

    async fn destination(
        &self,
        st: &mut CursorState,
        t: Target<'_>,
        o: &MoveOpts,
    ) -> Result<Option<(f64, f64)>> {
        match t {
            Target::Point(x, y) => Ok(Some((x, y))),
            Target::Element(el) => {
                let rect = match el.get_bounding_rect_with_iframe_offset().await {
                    Ok(r) => r,
                    Err(e) => {
                        println!("Error obtaining bounding rect for element: {e}");
                        match el.get_frame_local_rect().await {
                            Ok(r) => r,
                            Err(_) => return Ok(None),
                        }
                    }
                };
                if rect.width == 0.0 || rect.height == 0.0 {
                    println!("Could not find position for {el:?}");
                    return Ok(None);
                }
                Ok(Some(match o.relative_position {
                    // Python `calculate_absolute_offset`: `int(width * fraction)`.
                    Some((fx, fy)) => (
                        rect.x + (rect.width * fx).trunc(),
                        rect.y + (rect.height * fy).trunc(),
                    ),
                    None => {
                        let fx = st.rng.random_range(20..80) as f64 / 100.0;
                        let fy = st.rng.random_range(20..80) as f64 / 100.0;
                        (rect.x + rect.width * fx, rect.y + rect.height * fy)
                    }
                }))
            }
        }
    }

    pub(crate) async fn move_to_locked(
        &self,
        st: &mut CursorState,
        t: Target<'_>,
        o: MoveOpts,
    ) -> Result<()> {
        self.scroll_target_into_view(st, t).await?;
        let Some((x, y)) = self.destination(st, t, &o).await? else {
            return Ok(());
        };
        self.glide(st, (x, y), o).await
    }

    /// The movement itself: a jump, or a generated human curve from the current origin to `(x, y)`.
    async fn glide(&self, st: &mut CursorState, (x, y): (f64, f64), o: MoveOpts) -> Result<()> {
        self.fix_screen_xy(st).await?;
        if o.is_jump {
            self.do_move(st, x, y, o.is_mouse_pressed).await?;
            st.origin = (x, y);
            return Ok(());
        }
        let viewport = self.viewport().await?;
        let params = random_curve_parameters(&mut st.rng, viewport, st.origin, (x, y), o.steady);
        let points = generate_curve(&mut st.rng, st.origin, (x, y), &params);
        for (px, py) in points {
            self.do_move(st, px, py, o.is_mouse_pressed).await?;
            st.origin = (px, py);
        }
        st.origin = (x, y);
        Ok(())
    }

    /// Python: `WebCursor.move_to(element_or_point, ...)`.
    pub(crate) async fn move_to(&self, t: Target<'_>, o: MoveOpts) -> Result<()> {
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        self.move_to_locked(st, t, o).await
    }

    /// Python: `WebCursor.move_mouse_to_point(x, y, is_jump, steady)`.
    pub(crate) async fn move_mouse_to_point(
        &self,
        x: f64,
        y: f64,
        is_jump: bool,
        steady: bool,
    ) -> Result<()> {
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        // Python goes straight to the adjuster here: no scroll-into-view.
        self.glide(
            st,
            (x, y),
            MoveOpts {
                is_jump,
                steady,
                ..Default::default()
            },
        )
        .await
    }

    // ------------------------------------------------------------------ pressing and clicking

    async fn press(&self, x: f64, y: f64) -> Result<()> {
        self.page()
            .send("Input.dispatchMouseEvent", json!({"type": "mousePressed", "x": x, "y": y, "modifiers": 0, "buttons": 1, "button": "left", "clickCount": 1}))
            .await
            .map(|_| ())
    }

    async fn release(&self, x: f64, y: f64) -> Result<()> {
        self.page()
            .send("Input.dispatchMouseEvent", json!({"type": "mouseReleased", "x": x, "y": y, "modifiers": 0, "buttons": 0, "button": "left", "clickCount": 1}))
            .await
            .map(|_| ())
    }

    /// Python: `WebCursor.mouse_press(x, y)`.
    pub(crate) async fn mouse_press(&self, x: f64, y: f64) -> Result<()> {
        let _g = self.state().await;
        self.press(x, y).await
    }

    /// Python: `WebCursor.mouse_release(x, y)`.
    pub(crate) async fn mouse_release(&self, x: f64, y: f64) -> Result<()> {
        let _g = self.state().await;
        self.release(x, y).await
    }

    /// Python: `WebCursor._click`.
    async fn raw_click(
        &self,
        st: &mut CursorState,
        n: u32,
        release_condition: Option<&ReleaseCondition>,
        interval: f64,
        duration: Option<f64>,
    ) -> Result<()> {
        for _ in 0..n {
            let (x, y) = st.origin;
            self.press(x, y).await?;
            match duration.filter(|d| *d > 0.0) {
                Some(d) => tokio::time::sleep(Duration::from_secs_f64(d)).await,
                None => natural_sleep(&mut st.rng).await,
            }
            if let Some(cond) = release_condition {
                // `finally`: always release, even if the condition errors.
                let waited: Result<()> = async {
                    while !cond().await? {
                        tokio::time::sleep(Duration::from_secs_f64(interval)).await;
                    }
                    Ok(())
                }
                .await;
                self.release(x, y).await?;
                natural_sleep(&mut st.rng).await;
                waited?;
            } else {
                self.release(x, y).await?;
                natural_sleep(&mut st.rng).await;
            }
        }
        Ok(())
    }

    /// Our extension: overshoot the target by a few pixels, pause, and correct before pressing.
    async fn hesitate(&self, st: &mut CursorState) -> Result<()> {
        if !self.profile.click_hesitation || st.rng.random::<f64>() >= 0.3 {
            return Ok(());
        }
        let (x, y) = st.origin;
        let sign = |r: &mut dyn rand::RngCore| if r.random::<bool>() { 1.0 } else { -1.0 };
        let (ox, oy) = (
            x + sign(&mut st.rng) * st.rng.random_range(3.0..9.0),
            y + sign(&mut st.rng) * st.rng.random_range(3.0..9.0),
        );
        let quick = |n: usize, tween: Tween| CurveParams {
            offset_boundary_x: 1,
            offset_boundary_y: 1,
            knots_count: 1,
            distortion_mean: 0.0,
            distortion_st_dev: 0.3,
            distortion_frequency: 0.2,
            tween,
            target_points: n,
        };
        for (px, py) in generate_curve(&mut st.rng, (x, y), (ox, oy), &quick(6, Tween::EaseOutQuad))
        {
            self.do_move(st, px, py, false).await?;
        }
        tokio::time::sleep(Duration::from_millis(st.rng.random_range(60..160))).await;
        for (px, py) in generate_curve(
            &mut st.rng,
            (ox, oy),
            (x, y),
            &quick(5, Tween::EaseInOutSine),
        ) {
            self.do_move(st, px, py, false).await?;
        }
        st.origin = (x, y);
        Ok(())
    }

    pub(crate) async fn click_locked(
        &self,
        st: &mut CursorState,
        t: Target<'_>,
        c: ClickOpts,
    ) -> Result<()> {
        if !c.skip_move {
            self.move_to_locked(
                st,
                t,
                MoveOpts {
                    relative_position: c.relative_position,
                    steady: c.steady,
                    ..Default::default()
                },
            )
            .await?;
            self.hesitate(st).await?;
            natural_sleep(&mut st.rng).await;
        }
        // Python: with `skip_move` the press goes to the cursor's *current* position (Cloudflare's hidden-cursor flow
        // jumps there first and then clicks with `skip_move`).
        self.raw_click(st, c.number_of_clicks, None, 0.5, Some(c.click_duration))
            .await
    }

    /// Python: `WebCursor.click(...)`.
    pub(crate) async fn click(&self, t: Target<'_>, c: ClickOpts) -> Result<()> {
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        self.click_locked(st, t, c).await
    }

    /// Python: `click_at_point(x, y, skip_move)` — a human click (curve, hesitation) when human mode is on,
    /// otherwise `Tab.click_at_point`: move, 70 ms, press, 90 ms, release.
    pub(crate) async fn click_point(&self, x: f64, y: f64, skip_move: bool) -> Result<()> {
        if self.is_enabled() {
            return self
                .click(
                    Target::Point(x, y),
                    ClickOpts {
                        skip_move,
                        ..Default::default()
                    },
                )
                .await;
        }
        let tab = self.page();
        tab.send(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseMoved", "x": x, "y": y}),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(70)).await;
        tab.send(
            "Input.dispatchMouseEvent",
            json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1}),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(90)).await;
        tab.send(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1}),
        )
        .await
        .map(|_| ())
    }

    /// Python: `WebCursor.mouse_press_and_hold(x, y, release_condition, interval, click_duration)`.
    pub(crate) async fn mouse_press_and_hold(
        &self,
        x: f64,
        y: f64,
        cond: Option<ReleaseCondition>,
        interval: f64,
        duration: Option<f64>,
    ) -> Result<()> {
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        self.glide(st, (x, y), MoveOpts::default()).await?;
        self.raw_click(st, 1, cond.as_ref(), interval, duration)
            .await
    }

    /// Python: `WebCursor.drag_and_drop(from, to, from_relative, to_relative, steady)`.
    pub(crate) async fn drag_and_drop(
        &self,
        from: Target<'_>,
        to: Option<Target<'_>>,
        from_rel: Option<(f64, f64)>,
        to_rel: Option<(f64, f64)>,
        steady: bool,
    ) -> Result<()> {
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        self.move_to_locked(
            st,
            from,
            MoveOpts {
                relative_position: from_rel,
                steady,
                ..Default::default()
            },
        )
        .await?;
        match to {
            None => self.raw_click(st, 1, None, 0.5, None).await,
            Some(to) => {
                let (x, y) = st.origin;
                self.press(x, y).await?;
                self.move_to_locked(
                    st,
                    to,
                    MoveOpts {
                        relative_position: to_rel,
                        steady,
                        is_mouse_pressed: true,
                        ..Default::default()
                    },
                )
                .await?;
                let (x, y) = st.origin;
                self.release(x, y).await
            }
        }
    }

    /// Python: `WebCursor.control_scroll_bar(element, amount_by_percentage, orientation, steady)`.
    pub(crate) async fn control_scroll_bar(
        &self,
        el: &Element,
        amount: f64,
        horizontal: bool,
        steady: bool,
    ) -> Result<()> {
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        self.move_to_locked(st, Target::Element(el), MoveOpts::default())
            .await?;
        let (x, y) = st.origin;
        self.page()
            .send(
                "Input.dispatchMouseEvent",
                json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1}),
            )
            .await?;
        let other = st.rng.random_range(0..=100) as f64 / 100.0;
        let rel = if horizontal {
            (amount, other)
        } else {
            (other, amount)
        };
        self.move_to_locked(
            st,
            Target::Element(el),
            MoveOpts {
                relative_position: Some(rel),
                steady,
                ..Default::default()
            },
        )
        .await?;
        let (x, y) = st.origin;
        self.page()
            .send(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1}),
            )
            .await
            .map(|_| ())
    }

    // ------------------------------------------------------------------ overlay

    /// Python: `WebCursor.delete_cursor()`.
    pub async fn delete_cursor(&self) -> Result<()> {
        let g = self.state().await;
        let name = g.as_ref().expect("cursor exists").dot_name.clone();
        drop(g);
        self.page()
            .evaluate(
                &format!("HTMLMarqueeElement.prototype.{name}?.remove()"),
                None,
            )
            .await
            .map(|_| ())
    }

    /// Python: `WebCursor.hide_cursor_movements()` / the `_show_cursor_movements` flag.
    pub async fn set_show_cursor_movements(&self, show: bool) -> bool {
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        std::mem::replace(&mut st.show, show)
    }

    pub async fn show_cursor_movements(&self) -> bool {
        self.state().await.as_ref().expect("cursor exists").show
    }

    /// The cursor's current position (top-level viewport coordinates).
    pub async fn position(&self) -> (f64, f64) {
        self.state().await.as_ref().expect("cursor exists").origin
    }
}

impl HumanShared {
    /// Our idle-jitter extension: a small curved move (3–15 px) now and then while the scraper waits. Does nothing
    /// unless human mode is on with `IdleStyle::Jitter`, the cursor has been used, and no human action is running.
    pub(crate) async fn idle_tick(&self) {
        use super::IdleStyle;
        if !self.is_enabled() || self.profile.idle != IdleStyle::Jitter {
            return;
        }
        let Some(mut g) = self.try_state() else {
            return;
        };
        let st = g.as_mut().expect("checked by try_state");
        if st.origin == (0.0, 0.0) || st.last_idle.elapsed() < Duration::from_millis(1500) {
            return;
        }
        st.last_idle = std::time::Instant::now();
        if st.rng.random::<f64>() > 0.6 {
            return;
        }
        let delta = |r: &mut rand_chacha::ChaCha8Rng| {
            let m = r.random_range(3.0..15.0);
            if r.random::<bool>() {
                m
            } else {
                -m
            }
        };
        let (dx, dy) = (delta(&mut st.rng), delta(&mut st.rng));
        let to = ((st.origin.0 + dx).max(1.0), (st.origin.1 + dy).max(1.0));
        let n = st.rng.random_range(8..14);
        let p = CurveParams {
            offset_boundary_x: 2,
            offset_boundary_y: 2,
            knots_count: 1,
            distortion_mean: 0.0,
            distortion_st_dev: 0.3,
            distortion_frequency: 0.3,
            tween: Tween::EaseInOutSine,
            target_points: n,
        };
        let from = st.origin;
        for (x, y) in generate_curve(&mut st.rng, from, to, &p) {
            if self.dispatch_move(x, y, false).await.is_err() {
                return;
            }
            let ms = st.rng.random_range(6..14);
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        st.origin = to;
        if st.show {
            let _ = self.update_dot(st, to.0, to.1).await;
        }
    }
}
