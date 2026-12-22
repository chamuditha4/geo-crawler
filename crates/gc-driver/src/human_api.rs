//! Human-mode API of the `Driver`. Python: `enable_human_mode` & friends, `click_at_point`, `move_mouse_*`,
//! `mouse_press*`, `drag_and_drop` (driver.py) and `with_human_mode*` (driver_utils.py).
//!
//! Python's `with_human_mode(driver, action)` switches human mode on for the action and restores it afterwards. Here the
//! cursor is created lazily by every action that needs it, and the *flag* only decides what `click()` /
//! `click_at_point()` / `type()` do — so these always move like a human, even when the flag is off.

use crate::driver::{sleep_for_n_seconds, Driver};
use crate::element::Element;
use crate::human::{ClickOpts, IdleStyle, MoveOpts, ReleaseCondition, ScrollStyle, Target};
use gc_utils::Result;
use std::sync::atomic::Ordering;
use std::time::Duration;

impl Driver {
    /// Python: `Driver.enable_human_mode()` — creates the `WebCursor` on first use.
    pub fn enable_human_mode(&self) {
        self.human().enabled.store(true, Ordering::SeqCst);
    }

    /// Python: `Driver.disable_human_mode()` — only flips the flag; the cursor position persists.
    pub fn disable_human_mode(&self) {
        self.human().enabled.store(false, Ordering::SeqCst);
    }

    /// Python: `Driver.is_human_mode_enabled`.
    pub fn is_human_mode_enabled(&self) -> bool {
        self.human().is_enabled()
    }

    /// Python: `Driver.click(selector, wait, skip_move)`.
    pub async fn click_with(
        &self,
        selector: &str,
        wait: Option<f64>,
        skip_move: bool,
    ) -> Result<()> {
        self.wait_for_element(selector, wait)
            .await?
            .click_with(skip_move)
            .await
    }

    /// Python: `Driver.click_at_point(x, y, skip_move=False)` (top-level viewport coordinates).
    pub async fn click_at_point(&self, x: f64, y: f64, skip_move: bool) -> Result<()> {
        self.human().click_point(x, y, skip_move).await
    }

    /// Python: `Driver.move_mouse_to_point(x, y, is_jump=False)`.
    pub async fn move_mouse_to_point(&self, x: f64, y: f64, is_jump: bool) -> Result<()> {
        self.human().move_mouse_to_point(x, y, is_jump, false).await
    }

    /// Python: `Driver.move_mouse_to_element(selector, wait, is_jump)` — `false` (after printing) if not found.
    pub async fn move_mouse_to_element(
        &self,
        selector: &str,
        wait: Option<f64>,
        is_jump: bool,
    ) -> Result<bool> {
        match self.select(selector, wait).await? {
            None => {
                println!("Element not found for selector: {selector}");
                Ok(false)
            }
            Some(el) => {
                el.move_mouse_here(is_jump).await?;
                Ok(true)
            }
        }
    }

    /// Python: `Driver.mouse_press(x, y)`.
    pub async fn mouse_press(&self, x: f64, y: f64) -> Result<()> {
        self.human().mouse_press(x, y).await
    }

    /// Python: `Driver.mouse_release(x, y)`.
    pub async fn mouse_release(&self, x: f64, y: f64) -> Result<()> {
        self.human().mouse_release(x, y).await
    }

    /// Python: `Driver.mouse_press_and_hold(x, y, release_condition, release_condition_check_interval, click_duration)`.
    pub async fn mouse_press_and_hold(
        &self,
        x: f64,
        y: f64,
        release_condition: Option<ReleaseCondition>,
        check_interval: f64,
        click_duration: Option<f64>,
    ) -> Result<()> {
        self.human()
            .mouse_press_and_hold(x, y, release_condition, check_interval, click_duration)
            .await
    }

    /// Python: `Driver.drag_and_drop(from_point, to_point)`.
    pub async fn drag_and_drop(&self, from: (f64, f64), to: (f64, f64)) -> Result<()> {
        self.human()
            .drag_and_drop(
                Target::Point(from.0, from.1),
                Some(Target::Point(to.0, to.1)),
                None,
                None,
                false,
            )
            .await
    }

    /// Python: `WebCursor.click(...)` with every option, on an element.
    pub async fn human_click(&self, el: &Element, opts: ClickOpts) -> Result<()> {
        self.human().click(Target::Element(el), opts).await
    }

    /// Python: `WebCursor.move_to(...)` with every option, on an element.
    pub async fn human_move_to(&self, el: &Element, opts: MoveOpts) -> Result<()> {
        self.human().move_to(Target::Element(el), opts).await
    }

    /// Python: `WebCursor.delete_cursor()` — removes the red dot.
    pub async fn delete_cursor(&self) -> Result<()> {
        self.human().delete_cursor().await
    }

    /// Python: `WebCursor.hide_cursor_movements()`; returns the previous setting so callers can restore it
    /// (`with_human_mode_hidden_cursor`).
    pub async fn show_cursor_movements(&self, show: bool) -> bool {
        self.human().set_show_cursor_movements(show).await
    }

    /// The cursor's current position (top-level viewport coordinates).
    pub async fn cursor_position(&self) -> (f64, f64) {
        self.human().position().await
    }

    /// Python: `sleep_for_n_seconds`, but with our idle jitter while waiting (human mode + `IdleStyle::Jitter`).
    pub(crate) async fn sleep_idle(&self, n: f64) {
        let h = self.human();
        if !(h.is_enabled() && h.profile().idle == IdleStyle::Jitter) || n <= 0.0 {
            return sleep_for_n_seconds(n).await;
        }
        if n.fract() == 0.0 {
            println!("Sleeping for {} seconds...", n as i64);
        } else {
            println!("Sleeping for {} seconds...", gc_utils::py_float_repr(n));
        }
        let end = std::time::Instant::now() + Duration::from_secs_f64(n);
        while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
            h.idle_tick().await;
            tokio::time::sleep(left.min(Duration::from_millis(400))).await;
        }
    }

    /// Our reading-pause extension (after `get()`).
    pub(crate) async fn reading_pause(&self) {
        let h = self.human();
        if !(h.is_enabled() && h.profile().reading_pause) {
            return;
        }
        let Ok(text) = self.page_text().await else {
            return;
        };
        let mut g = h.state().await;
        let d = crate::human::timing::reading_pause(
            &mut g.as_mut().expect("cursor exists").rng,
            text.chars().count(),
        );
        drop(g);
        tokio::time::sleep(d).await;
    }

    /// Wheel scrolling applies when human mode is on and the profile asks for it.
    fn wheel(&self) -> Option<&std::sync::Arc<crate::human::HumanShared>> {
        Some(self.human()).filter(|h| h.is_enabled() && h.profile().scrolling == ScrollStyle::Wheel)
    }

    pub(crate) async fn wheel_scroll_page(&self, by: i64) -> Result<bool> {
        match self.wheel() {
            Some(h) => h.wheel_scroll(by).await.map(|_| true),
            None => Ok(false),
        }
    }

    pub(crate) async fn wheel_scroll_page_to_bottom(&self) -> Result<bool> {
        match self.wheel() {
            Some(h) => h.wheel_scroll_to_bottom().await.map(|_| true),
            None => Ok(false),
        }
    }
}
