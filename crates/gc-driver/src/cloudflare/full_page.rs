//! The full-page "Just a moment..." interstitial. Python: `solve_full_cf`.

use super::{hidden_cursor, CloudflareTimings};
use crate::driver::Driver;
use gc_utils::{Error, Result};
use std::time::Instant;

impl Driver {
    /// Python: `click_restoring_human_behaviour(driver, checkbox)` — a hidden-cursor jump + click.
    pub(crate) async fn click_checkbox_hidden(
        &self,
        checkbox: &crate::element::Element,
    ) -> Result<()> {
        hidden_cursor(self, || async {
            checkbox.move_mouse_here(true).await?;
            checkbox.click_with(true).await
        })
        .await
    }

    /// Wait (polling) for the widget content; `Ok(None)` means Cloudflare is gone (document is ready).
    async fn content_or_gone(
        &self,
        t: &CloudflareTimings,
    ) -> Result<Option<crate::element::Element>> {
        let start = Instant::now();
        loop {
            if let Some(c) = self.get_iframe_content().await? {
                return Ok(Some(c));
            }
            if !self.is_bot_detected_by_cloudflare().await? {
                self.wait_document_ready(t).await?;
                return Ok(None);
            }
            if start.elapsed() > t.content_budget {
                self.cf_say("Cloudflare has not given us a captcha. Exiting ...");
                return Err(Error::CloudflareDetection);
            }
            self.quiet_sleep(t.content_poll).await;
        }
    }

    /// Python: `solve_full_cf(driver)`.
    pub(crate) async fn solve_full_cf(&self, t: &CloudflareTimings) -> Result<()> {
        if self.content_or_gone(t).await?.is_none() {
            return Ok(());
        }
        let previous_ray_id = self.get_rayid().await?;
        let start = Instant::now();
        loop {
            let Some(content) = self.content_or_gone(t).await? else {
                return Ok(());
            };
            if let Some(checkbox) = Self::get_checkbox(&content).await? {
                self.click_checkbox_hidden(&checkbox).await?;
                self.wait_till_cloudflare_leaves(t, previous_ray_id.as_deref())
                    .await?;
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
