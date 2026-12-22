//! Embedded Turnstile widgets. Python: `solve_widget_cf`.

use super::detect::Widget;
use super::{hidden_cursor, CloudflareTimings};
use crate::driver::Driver;
use gc_utils::{Error, Result};
use rand::Rng;
use std::time::Instant;

enum WidgetWait {
    /// Cloudflare disappeared (python: `"bot_not_detected"`).
    Gone,
    Content(crate::element::Element),
    /// The widget cannot be inspected: click it by coordinates.
    Closed,
}

impl Driver {
    /// Python: `wait_for_widget_iframe(driver)`.
    async fn wait_for_widget_iframe(&self, t: &CloudflareTimings) -> Result<WidgetWait> {
        let start = Instant::now();
        loop {
            match self.get_widget_iframe().await? {
                Widget::Content(c) => return Ok(WidgetWait::Content(c)),
                Widget::Closed => return Ok(WidgetWait::Closed),
                Widget::Missing => {}
            }
            if !self.is_bot_detected_by_cloudflare().await? {
                return Ok(WidgetWait::Gone);
            }
            if start.elapsed() > t.content_budget {
                self.cf_say("Cloudflare has not given us a captcha. Exiting ...");
                return Err(Error::CloudflareDetection);
            }
            self.quiet_sleep(t.content_poll).await;
        }
    }

    /// Python: `click_clf_checkbox_widget` / `perform_click` — a coordinate click on the Turnstile host: 30 px from its
    /// left edge, vertically centred, ±5 px of jitter, done with a hidden-cursor jump.
    async fn click_widget_by_coordinates(&self) -> Result<()> {
        let Some(parent) = self.get_turnstile_parent().await? else {
            return Ok(());
        };
        let rect = parent.get_bounding_rect_with_iframe_offset().await?;
        let (dx, dy) = {
            let mut rng = rand::rng();
            (
                rng.random_range(-5..=5) as f64,
                rng.random_range(-5..=5) as f64,
            )
        };
        let (x, y) = (rect.x + 30.0 + dx, rect.y + rect.height / 2.0 + dy);
        // Python's version calls `move_mouse_to_point(is_jump=True)` without the point (a TypeError upstream);
        // the intended behaviour is to jump to the point first and then click without moving.
        hidden_cursor(self, || async {
            self.move_mouse_to_point(x, y, true).await?;
            self.click_at_point(x, y, true).await
        })
        .await
    }

    /// Python: `solve_widget_cf(driver)`.
    pub(crate) async fn solve_widget_cf(&self, t: &CloudflareTimings) -> Result<()> {
        match self.wait_for_widget_iframe(t).await? {
            WidgetWait::Gone => return self.wait_document_ready(t).await,
            WidgetWait::Closed => {
                self.quiet_sleep(t.closed_root_pause).await; // let it load
                return self.click_widget_by_coordinates().await;
            }
            WidgetWait::Content(_) => {}
        }
        let start = Instant::now();
        loop {
            let content = match self.wait_for_widget_iframe(t).await? {
                WidgetWait::Gone => return self.wait_document_ready(t).await,
                WidgetWait::Closed => return Err(Error::ShadowRootClosed),
                WidgetWait::Content(c) => c,
            };
            if self.widget_token_present().await? || Self::is_success(&content).await? {
                return self.wait_document_ready(t).await;
            }
            if let Some(checkbox) = Self::get_checkbox(&content).await? {
                self.click_checkbox_hidden(&checkbox).await?;
                self.wait_till_cloudflare_leaves_widget(t).await?;
                return self.wait_document_ready(t).await;
            }
            if start.elapsed() > t.checkbox_budget {
                self.cf_say("Cloudflare has not given us a captcha. Exiting ...");
                return Err(Error::CloudflareDetection);
            }
            self.quiet_sleep(t.check_interval).await;
        }
    }
}
