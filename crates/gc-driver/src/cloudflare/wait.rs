//! Document readiness and the "wait until Cloudflare leaves" state machines.

use super::CloudflareTimings;
use crate::driver::Driver;
use gc_utils::{Error, Result};
use std::time::{Duration, Instant};

impl Driver {
    /// Python: `wait_till_document_is_ready(driver._tab, wait_for_complete_page_load)` with the solver's timings.
    pub(crate) async fn wait_document_ready(&self, t: &CloudflareTimings) -> Result<()> {
        self.tab()
            .wait_till_document_is_ready_with(
                self.config().cfg.wait_for_complete_page_load,
                t.document_timeout.as_secs_f64(),
                t.document_poll,
            )
            .await
    }

    /// A wait that keeps the human extras (idle jitter) alive without Python's printing `sleep`.
    pub(crate) async fn quiet_sleep(&self, d: Duration) {
        let h = self.human();
        let idle = h.is_enabled() && h.profile().idle == crate::human::IdleStyle::Jitter;
        if !idle {
            return tokio::time::sleep(d).await;
        }
        let end = Instant::now() + d;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            h.idle_tick().await;
            tokio::time::sleep(left.min(Duration::from_millis(250))).await;
        }
    }

    /// Python: `wait_till_cloudflare_leaves(driver, previous_ray_id)`.
    pub(crate) async fn wait_till_cloudflare_leaves(
        &self,
        t: &CloudflareTimings,
        previous_ray_id: Option<&str>,
    ) -> Result<()> {
        let mut wait_time = t.leave_budget;
        let mut start = Instant::now();
        loop {
            if !self.is_bot_detected_by_cloudflare().await? {
                return Ok(());
            }
            if let Some(current) = self.get_rayid().await? {
                if Some(current.as_str()) != previous_ray_id {
                    // Cloudflare re-issued the challenge: a fresh, shorter budget.
                    wait_time = t.reissued_budget;
                    start = Instant::now();
                    loop {
                        if !self.is_bot_detected_by_cloudflare().await? {
                            return Ok(());
                        }
                        if let Some(content) = self.get_iframe_content().await? {
                            if Self::get_checkbox(&content).await?.is_some()
                                || Self::is_taking_long(&content).await?
                            {
                                self.cf_say("Cloudflare has detected us. Exiting ...");
                                return Err(Error::CloudflareDetection);
                            }
                        }
                        if start.elapsed() > wait_time {
                            self.cf_say("Cloudflare has not given us a captcha. Exiting ...");
                            return Err(Error::CloudflareDetection);
                        }
                        self.quiet_sleep(t.check_interval).await;
                    }
                }
            }
            if start.elapsed() > wait_time {
                self.cf_say(
                    "Cloudflare is taking too long to verify Captcha Submission. Exiting ...",
                );
                return Err(Error::CloudflareDetection);
            }
            self.quiet_sleep(t.check_interval).await;
        }
    }

    /// Python: `wait_till_cloudflare_leaves_widget(driver)`.
    pub(crate) async fn wait_till_cloudflare_leaves_widget(
        &self,
        t: &CloudflareTimings,
    ) -> Result<()> {
        let start = Instant::now();
        loop {
            if self.widget_token_present().await? {
                return Ok(());
            }
            if let super::detect::Widget::Content(content) = self.get_widget_iframe().await? {
                if Self::is_success(&content).await? {
                    return Ok(());
                }
                if Self::is_failure(&content).await? || Self::is_taking_long(&content).await? {
                    self.cf_say("Cloudflare has detected us. Exiting ...");
                    return Err(Error::CloudflareDetection);
                }
            }
            if !self.is_bot_detected_by_cloudflare().await? {
                return Ok(());
            }
            if start.elapsed() > t.leave_budget {
                self.cf_say("Cloudflare has detected us. Exiting ...");
                return Err(Error::CloudflareDetection);
            }
            self.quiet_sleep(t.check_interval).await;
        }
    }

    /// `CloudflareMode::WaitOnly`: never click; give a non-interactive challenge `timeout` to clear by itself.
    pub(crate) async fn wait_only(&self, t: &CloudflareTimings, timeout: Duration) -> Result<()> {
        let start = Instant::now();
        while self.is_bot_detected_by_cloudflare().await? {
            if start.elapsed() > timeout {
                self.cf_say(&format!(
                    "Cloudflare did not clear by itself within {} seconds. Exiting ...",
                    timeout.as_secs_f64()
                ));
                return Err(Error::CloudflareDetection);
            }
            self.quiet_sleep(t.check_interval.min(Duration::from_millis(500)))
                .await;
        }
        self.wait_document_ready(t).await
    }
}
