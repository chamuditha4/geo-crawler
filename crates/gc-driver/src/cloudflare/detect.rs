//! Detection (`Opponent`) and the page-structure helpers of the solver.

use super::Opponent;
use crate::driver::Driver;
use crate::element::Element;
use gc_utils::{Error, Result};

/// Visible Turnstile widgets only: an invisible Turnstile (`#cf-invisible-turnstile`) is **not** a detection.
pub const TURNSTILE_SELECTOR: &str =
    r#"[name="cf-turnstile-response"]:not(#cf-invisible-turnstile [name="cf-turnstile-response"])"#;

/// What `get_widget_iframe` found.
pub(crate) enum Widget {
    /// The content inside the widget's iframe (its closed shadow root).
    Content(Element),
    /// Not (yet) there.
    Missing,
    /// The iframe exists but its inside cannot be inspected (Python: `ShadowRootClosedException`).
    Closed,
}

/// Errors that just mean "the page is navigating right now".
fn is_navigation_noise(e: &Error) -> bool {
    let m = e.to_string();
    m.contains("Cannot find context")
        || m.contains("navigated or closed")
        || m.contains("Execution context was destroyed")
}

impl Driver {
    /// Python: `Driver.get_bot_detected_by()`.
    pub async fn get_bot_detected_by(&self) -> Result<Option<Opponent>> {
        let mut last = None;
        for _ in 0..3 {
            match self.detect_once().await {
                Err(e) if is_navigation_noise(&e) => {
                    last = Some(e);
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
                r => return r,
            }
        }
        Err(last.expect("loop ran"))
    }

    async fn detect_once(&self) -> Result<Option<Opponent>> {
        if self.title().await? == "Just a moment..." {
            return Ok(Some(Opponent::Cloudflare));
        }
        if self.select(TURNSTILE_SELECTOR, None).await?.is_some() {
            return Ok(Some(Opponent::Cloudflare));
        }
        if self
            .get_element_containing_text("Please verify you are a human", None, None)
            .await?
            .is_some()
        {
            return Ok(Some(Opponent::PerimeterX));
        }
        Ok(None)
    }

    /// Python: `Driver.is_bot_detected()`.
    pub async fn is_bot_detected(&self) -> Result<bool> {
        Ok(self.get_bot_detected_by().await?.is_some())
    }

    /// Python: `Driver.is_bot_detected_by_cloudflare()`.
    pub async fn is_bot_detected_by_cloudflare(&self) -> Result<bool> {
        Ok(self.get_bot_detected_by().await? == Some(Opponent::Cloudflare))
    }

    /// Python: `get_rayid` — text of `.ray-id code` (one attempt: Python waits 4 s here on every miss, see PARITY.md).
    pub(crate) async fn get_rayid(&self) -> Result<Option<String>> {
        match self.select(".ray-id code", None).await? {
            Some(e) => Ok(Some(e.text().await?)),
            None => Ok(None),
        }
    }

    /// Python: `get_turnstile_parent` — the parent of the Turnstile response input. A page can carry several (e.g. an
    /// invisible auto-widget next to the visible one, as on nopecha's demo); Python takes the first match, which can be
    /// the hidden one. We take the first whose box has a size, falling back to the first match.
    pub(crate) async fn get_turnstile_parent(&self) -> Result<Option<Element>> {
        let inputs = self.select_all(TURNSTILE_SELECTOR, None).await?;
        let mut first = None;
        for input in inputs {
            let Some(parent) = input.parent().await? else {
                continue;
            };
            if let Ok(r) = parent.get_bounding_rect(false).await {
                if r.width > 0.0 && r.height > 0.0 {
                    return Ok(Some(parent));
                }
            }
            first.get_or_insert(parent);
        }
        Ok(first)
    }

    /// Python: `get_iframe_content` — Turnstile host → its (closed) shadow root → the iframe's document → that
    /// document's (closed) shadow root, which holds the checkbox. Closed roots are reached through the DOM domain,
    /// and the cross-site iframe through its own target (`Scope`/`Tab::frame_tab`), so no `ShadowRootClosed` here.
    pub(crate) async fn get_iframe_content(&self) -> Result<Option<Element>> {
        Ok(match self.widget_once().await? {
            Widget::Content(c) => Some(c),
            _ => None,
        })
    }

    /// Python: `get_widget_iframe` (one attempt). Any error except "closed" counts as "not there yet".
    pub(crate) async fn get_widget_iframe(&self) -> Result<Widget> {
        match self.widget_once().await {
            Err(Error::ShadowRootClosed) => Ok(Widget::Closed),
            Err(_) => Ok(Widget::Missing),
            ok => ok,
        }
    }

    async fn widget_once(&self) -> Result<Widget> {
        let Some(parent) = self.get_turnstile_parent().await? else {
            return Ok(Widget::Missing);
        };
        let Some(root) = parent.get_shadow_root(None).await? else {
            return Ok(Widget::Missing);
        };
        let Some(iframe) = root.select("iframe", None).await? else {
            return Ok(Widget::Missing);
        };
        // A document that has not loaded yet is "missing"; a loaded one we cannot look into is "closed".
        if iframe.iframe_url().await.is_err() {
            return Ok(Widget::Missing);
        }
        let Some(body) = iframe.select("body", None).await? else {
            return Ok(Widget::Closed);
        };
        Ok(match body.get_shadow_root(None).await? {
            Some(c) => Widget::Content(c),
            None => Widget::Missing,
        })
    }

    /// Python: `get_checkbox(iframe)`.
    pub(crate) async fn get_checkbox(content: &Element) -> Result<Option<Element>> {
        content.select("input", None).await
    }

    /// Python: `is_taking_long(iframe)`.
    pub(crate) async fn is_taking_long(content: &Element) -> Result<bool> {
        Ok(content
            .run_js("(el) => (el.innerText || el.textContent).includes('is taking longer than expected')", None)
            .await?
            == serde_json::Value::Bool(true))
    }

    /// The text of every state panel (`[role=alert]`) of the widget that is currently displayed. Cloudflare now
    /// randomises the element ids (`#success` / `#fail` no longer exist), but the panels, their inline
    /// `display`/`visibility` styles and their texts ("Success!", "Verification failed", ...) are stable.
    async fn visible_panel_text(content: &Element) -> Result<String> {
        let v = content
            .run_js(
                "(el) => [...el.querySelectorAll('[role=alert]')].filter(a => a.style.display !== 'none' && a.style.visibility !== 'hidden').map(a => a.innerText || a.textContent).join(' | ')",
                None,
            )
            .await?;
        Ok(v.as_str().unwrap_or("").to_string())
    }

    /// Python: `issuccess(iframe)` — the legacy `#success` marker, or the modern "Success!" panel.
    pub(crate) async fn is_success(content: &Element) -> Result<bool> {
        if content
            .select(
                r#"#success[style="display: grid; visibility: visible;"]"#,
                None,
            )
            .await?
            .is_some()
        {
            return Ok(true);
        }
        Ok(Self::visible_panel_text(content)
            .await?
            .to_lowercase()
            .contains("success"))
    }

    /// Python: `isfailure(iframe)` — the legacy `#fail` marker, or a visible "Verification failed/expired" panel.
    pub(crate) async fn is_failure(content: &Element) -> Result<bool> {
        if content
            .select(
                r#"#fail[style="display: grid; visibility: visible;"]"#,
                None,
            )
            .await?
            .is_some()
        {
            return Ok(true);
        }
        let t = Self::visible_panel_text(content).await?.to_lowercase();
        Ok(t.contains("verification failed")
            || t.contains("verification expired")
            || t.contains("error"))
    }

    /// The visible widget already holds a token (its `cf-turnstile-response` input is filled): solved, whatever the
    /// widget's markup looks like. The most robust success signal there is.
    pub(crate) async fn widget_token_present(&self) -> Result<bool> {
        let Some(parent) = self.get_turnstile_parent().await? else {
            return Ok(false);
        };
        let Some(input) = parent
            .select(r#"[name="cf-turnstile-response"]"#, None)
            .await?
        else {
            return Ok(false);
        };
        Ok(input.value().await?.as_str().is_some_and(|v| !v.is_empty()))
    }
}
