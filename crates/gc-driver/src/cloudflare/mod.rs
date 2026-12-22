//! Bot detection and the Cloudflare bypass (Phase 6c, CLAUDE.md §4.3). Python: `solve_cloudflare_captcha.py`,
//! `opponent.py`, `Driver.get_bot_detected_by` & friends.
//!
//! - [`detect`]: who is blocking us, and the page structure helpers (ray id, Turnstile host, widget content).
//! - [`wait`]: document readiness and the "wait until Cloudflare leaves" state machines.
//! - [`full_page`]: the "Just a moment..." interstitial. [`widget`]: embedded Turnstile widgets.
//!
//! All user-facing messages are byte-identical to Python's; every timeout and poll interval lives in
//! [`CloudflareTimings`] (defaults = Python's values) so tests can shrink them.

pub mod detect;
pub mod full_page;
pub mod wait;
pub mod widget;

use crate::driver::Driver;
use gc_utils::{Error, Result};
use std::fmt;
use std::time::Duration;

/// Python: `Opponent`. Display strings are `"Cloudflare"` and `"PerimeterX"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opponent {
    Cloudflare,
    /// Detection only — Python has no solver for it, and neither do we.
    PerimeterX,
}

impl fmt::Display for Opponent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Opponent::Cloudflare => "Cloudflare",
            Opponent::PerimeterX => "PerimeterX",
        })
    }
}

/// How `get(...)` & co. react to a bot wall (CLAUDE.md §4.3.3).
#[derive(Debug, Clone, PartialEq)]
pub enum CloudflareMode {
    /// No detection, no bypass (Python `bypass_cloudflare=False`).
    Off,
    /// Python `bypass_cloudflare=True`: detect, then the full-page or the widget flow.
    Auto,
    /// Solve only the "Just a moment..." interstitial; leave widgets alone.
    FullPageOnly,
    /// Solve only embedded Turnstile widgets (forms, logins).
    WidgetOnly,
    /// Never click: wait for a non-interactive / managed challenge or an invisible Turnstile to clear by itself.
    WaitOnly { timeout: Duration },
    /// Detect, then `prompt_to_solve_captcha()` (banner + beep), then re-check.
    Manual,
    /// `Auto` first; on `CloudflareDetectionException` fall back to `Manual` (not in production).
    AutoThenManual,
}

/// Python `bypass_cloudflare=True/False`.
impl From<bool> for CloudflareMode {
    fn from(b: bool) -> Self {
        if b {
            CloudflareMode::Auto
        } else {
            CloudflareMode::Off
        }
    }
}

/// Every wait of the solver. `Default` equals Python's constants.
#[derive(Debug, Clone, PartialEq)]
pub struct CloudflareTimings {
    /// Poll for the widget/iframe content (Python `sleep(0.75)`).
    pub content_poll: Duration,
    /// How long to wait for the widget content to exist at all. Python waits forever (a page that never renders the
    /// widget hangs the scraper); we give up with `CloudflareDetectionException` after this long.
    pub content_budget: Duration,
    /// Budget for the checkbox to show up (Python `WAIT_TIME = 16`), full page and widget.
    pub checkbox_budget: Duration,
    /// Pause between checks (Python `sleep(1)`).
    pub check_interval: Duration,
    /// Budget for Cloudflare to leave after the click (Python `30`).
    pub leave_budget: Duration,
    /// Budget after Cloudflare re-issued the challenge (new ray id) (Python `12`).
    pub reissued_budget: Duration,
    /// Pause before the coordinate click when the widget's shadow root is unreachable (Python `0.75`).
    pub closed_root_pause: Duration,
    /// Poll interval of `wait_till_document_is_ready` (Python `0.1`).
    pub document_poll: Duration,
    /// Timeout of `wait_till_document_is_ready` (Python `60`).
    pub document_timeout: Duration,
}

impl Default for CloudflareTimings {
    fn default() -> Self {
        CloudflareTimings {
            content_poll: Duration::from_millis(750),
            content_budget: Duration::from_secs(60),
            checkbox_budget: Duration::from_secs(16),
            check_interval: Duration::from_secs(1),
            leave_budget: Duration::from_secs(30),
            reissued_budget: Duration::from_secs(12),
            closed_root_pause: Duration::from_millis(750),
            document_poll: Duration::from_millis(100),
            document_timeout: Duration::from_secs(60),
        }
    }
}

impl CloudflareTimings {
    /// Everything shrunk by `factor` (tests): `CloudflareTimings::scaled(0.05)`.
    pub fn scaled(factor: f64) -> Self {
        let d = Self::default();
        let s = |x: Duration| Duration::from_secs_f64(x.as_secs_f64() * factor);
        CloudflareTimings {
            content_poll: s(d.content_poll),
            content_budget: s(d.content_budget),
            checkbox_budget: s(d.checkbox_budget),
            check_interval: s(d.check_interval),
            leave_budget: s(d.leave_budget),
            reissued_budget: s(d.reissued_budget),
            closed_root_pause: s(d.closed_root_pause),
            document_poll: d.document_poll,
            document_timeout: d.document_timeout,
        }
    }
}

/// In production nobody can solve a captcha by hand: the manual modes behave like `Auto`.
pub(crate) fn effective_mode(mode: CloudflareMode, production: bool) -> CloudflareMode {
    match mode {
        CloudflareMode::Manual | CloudflareMode::AutoThenManual if production => {
            CloudflareMode::Auto
        }
        m => m,
    }
}

/// Python's `with_human_mode_hidden_cursor`: human mode on and cursor movements hidden for `f`, both restored after.
pub(crate) async fn hidden_cursor<T, Fut>(d: &Driver, f: impl FnOnce() -> Fut) -> Result<T>
where
    Fut: std::future::Future<Output = Result<T>>,
{
    let was_enabled = d.is_human_mode_enabled();
    d.enable_human_mode();
    let previous = d.show_cursor_movements(false).await;
    let r = f().await;
    d.show_cursor_movements(previous).await;
    if !was_enabled {
        d.disable_human_mode();
    }
    r
}

impl Driver {
    /// Print one of the solver's user-facing messages (byte-identical to Python's) and remember it.
    pub(crate) fn cf_say(&self, msg: &str) {
        println!("{msg}");
        self.cf_log_only(msg);
    }

    pub(crate) fn cf_log_only(&self, msg: &str) {
        self.cf_log().lock().unwrap().push(msg.to_string());
    }

    /// The solver's messages so far (`"Cloudflare has detected us. Exiting ..."`, ...), oldest first.
    pub fn cloudflare_log(&self) -> Vec<String> {
        self.cf_log().lock().unwrap().clone()
    }

    /// Python: `Driver.detect_and_bypass_cloudflare()` — [`CloudflareMode::Auto`].
    pub async fn detect_and_bypass_cloudflare(&self) -> Result<()> {
        self.detect_and_bypass_cloudflare_with(CloudflareMode::Auto)
            .await
    }

    /// Our extension: bypass with an explicit [`CloudflareMode`]. A `CloudflareDetectionException` also reports a
    /// ban on the current Proxy Timeline lease (so a retry gets a different proxy, CLAUDE.md §4.3.3).
    pub async fn detect_and_bypass_cloudflare_with(&self, mode: CloudflareMode) -> Result<()> {
        let r = self.run_cloudflare_mode(mode).await;
        if let Err(Error::CloudflareDetection) = &r {
            if let Some(s) = self.proxy_session() {
                s.banned_because("Cloudflare detection");
            }
        }
        r
    }

    async fn run_cloudflare_mode(&self, mode: CloudflareMode) -> Result<()> {
        let t = self.config().cfg.cloudflare_timings.clone();
        // In production nobody can solve a captcha by hand: Manual modes behave like Auto.
        let mode = effective_mode(mode, gc_utils::env::is_production());
        match mode {
            CloudflareMode::Off => Ok(()),
            CloudflareMode::Auto => self.bypass_if_detected(&t, true, true).await,
            CloudflareMode::FullPageOnly => self.bypass_if_detected(&t, true, false).await,
            CloudflareMode::WidgetOnly => self.bypass_if_detected(&t, false, true).await,
            CloudflareMode::WaitOnly { timeout } => self.wait_only(&t, timeout).await,
            CloudflareMode::Manual => self.manual(&t).await,
            CloudflareMode::AutoThenManual => match self.bypass_if_detected(&t, true, true).await {
                Err(Error::CloudflareDetection) => self.manual(&t).await,
                other => other,
            },
        }
    }

    /// Python: `bypass_if_detected(driver)`, restricted to the flows `full` / `widget` allow.
    async fn bypass_if_detected(
        &self,
        t: &CloudflareTimings,
        full: bool,
        widget: bool,
    ) -> Result<()> {
        if self.get_bot_detected_by().await? == Some(Opponent::Cloudflare) {
            if self.title().await? == "Just a moment..." {
                if full {
                    return self.solve_full_cf(t).await;
                }
            } else if widget {
                return self.solve_widget_cf(t).await;
            }
        }
        Ok(())
    }

    /// `Manual`: detect, ask a human, re-check (still blocked → `CloudflareDetectionException`).
    async fn manual(&self, t: &CloudflareTimings) -> Result<()> {
        if self.get_bot_detected_by().await?.is_none() {
            return Ok(());
        }
        self.prompt_to_solve_captcha().await;
        self.wait_document_ready(t).await?;
        if self.get_bot_detected_by().await?.is_some() {
            self.cf_say("Cloudflare is still blocking us after the manual attempt. Exiting ...");
            return Err(Error::CloudflareDetection);
        }
        Ok(())
    }

    /// Python: `Driver.prompt_to_solve_captcha()` — ASCII banner, then waits for Enter (with the beep).
    pub async fn prompt_to_solve_captcha(&self) -> Option<String> {
        self.cf_log_only("Manual captcha solve requested (prompt_to_solve_captcha)");
        println!();
        println!("   __ _ _ _    _                          _       _           ");
        println!("  / _(_) | |  (_)                        | |     | |          ");
        println!(" | |_ _| | |   _ _ __      ___ __ _ _ __ | |_ ___| |__   __ _ ");
        println!(r" |  _| | | |  | | `_ \    / __/ _` | `_ \| __/ __| `_ \ / _` |");
        println!(" | | | | | |  | | | | |  | (_| (_| | |_) | || (__| | | | (_| |");
        println!(r" |_| |_|_|_|  |_|_| |_|   \___\__,_| .__/ \__\___|_| |_|\__,_|");
        println!("                                   | |                        ");
        println!("                                   |_|                        ");
        println!();
        self.prompt("Press fill in the captcha, then press enter to continue ...")
            .await
    }

    /// Our extension: the Turnstile token (`cf-turnstile-response`) once a widget is solved, for forms that submit it.
    pub async fn get_turnstile_token(&self) -> Result<Option<String>> {
        let v = self
            .run_js(
                "const t = [...document.querySelectorAll('[name=\"cf-turnstile-response\"]')].map(e => e.value).find(v => v); return t || null;",
                None,
            )
            .await?;
        Ok(v.as_str().map(String::from))
    }

    /// Like [`Driver::get_turnstile_token`], polling for up to `wait` seconds for the token to appear.
    pub async fn wait_for_turnstile_token(&self, wait: f64) -> Result<Option<String>> {
        let start = std::time::Instant::now();
        loop {
            if let Some(t) = self.get_turnstile_token().await? {
                return Ok(Some(t));
            }
            if start.elapsed().as_secs_f64() >= wait {
                return Ok(None);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bool_maps_to_auto_and_off() {
        assert_eq!(CloudflareMode::from(true), CloudflareMode::Auto);
        assert_eq!(CloudflareMode::from(false), CloudflareMode::Off);
    }

    #[test]
    fn manual_modes_act_like_auto_in_production_only() {
        for m in [CloudflareMode::Manual, CloudflareMode::AutoThenManual] {
            assert_eq!(effective_mode(m.clone(), true), CloudflareMode::Auto);
            assert_eq!(effective_mode(m.clone(), false), m);
        }
        assert_eq!(
            effective_mode(CloudflareMode::WidgetOnly, true),
            CloudflareMode::WidgetOnly
        );
    }

    #[test]
    fn default_timings_are_pythons() {
        let t = CloudflareTimings::default();
        assert_eq!(
            (
                t.content_poll.as_millis(),
                t.checkbox_budget.as_secs(),
                t.check_interval.as_secs()
            ),
            (750, 16, 1)
        );
        assert_eq!(
            (
                t.leave_budget.as_secs(),
                t.reissued_budget.as_secs(),
                t.closed_root_pause.as_millis()
            ),
            (30, 12, 750)
        );
        assert_eq!(
            (t.document_poll.as_millis(), t.document_timeout.as_secs()),
            (100, 60)
        );
        assert!(CloudflareTimings::scaled(0.1).leave_budget < t.leave_budget);
    }

    #[test]
    fn opponent_display() {
        assert_eq!(Opponent::Cloudflare.to_string(), "Cloudflare");
        assert_eq!(Opponent::PerimeterX.to_string(), "PerimeterX");
    }
}
