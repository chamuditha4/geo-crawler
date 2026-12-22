//! Wheel scrolling (our extension, CLAUDE.md §4.4.5): real `mouseWheel` events at the cursor position, in bursts of
//! 3–8 ticks of about ±100 px with eased deltas, 20–60 ms between ticks and 150–600 ms between bursts, sometimes
//! scrolling back a little. The net distance is exact whenever the page allows it.

use super::cursor::{MoveOpts, Target};
use super::{CursorState, HumanShared};
use gc_utils::Result;
use rand::Rng;
use serde_json::json;
use std::time::Duration;

/// Delta of tick `t` out of `ticks` in a burst: a sine-shaped envelope around 100 px (60–140 px).
pub fn tick_delta(t: usize, ticks: usize) -> i64 {
    let phase = (t as f64 + 0.5) / ticks as f64;
    (100.0 * (0.6 + 0.8 * (std::f64::consts::PI * phase).sin())).round() as i64
}

impl HumanShared {
    async fn wheel(&self, x: f64, y: f64, dy: i64) -> Result<()> {
        self.page()
            .send(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": 0, "deltaY": dy}),
            )
            .await
            .map(|_| ())
    }

    /// Make sure the pointer is somewhere inside the page (a wheel event needs a position).
    async fn ensure_positioned(&self, st: &mut CursorState) -> Result<()> {
        if st.origin == (0.0, 0.0) {
            let v = self
                .page()
                .evaluate("return [window.innerWidth, window.innerHeight]", None)
                .await?;
            let (w, h) = (
                v[0].as_f64().unwrap_or(1280.0),
                v[1].as_f64().unwrap_or(720.0),
            );
            let (x, y) = (
                w * st.rng.random_range(0.35..0.65),
                h * st.rng.random_range(0.35..0.65),
            );
            self.move_to_locked(st, Target::Point(x.trunc(), y.trunc()), MoveOpts::default())
                .await?;
        }
        Ok(())
    }

    /// One burst of wheel ticks moving at most `remaining` px (signed); returns what was actually sent.
    async fn burst(&self, st: &mut CursorState, remaining: i64) -> Result<i64> {
        let dir = remaining.signum();
        let ticks = st.rng.random_range(3..=8usize);
        let mut left = remaining.abs();
        let mut sent = 0;
        for t in 0..ticks {
            if left == 0 {
                break;
            }
            let d = tick_delta(t, ticks).min(left);
            let (x, y) = st.origin;
            self.wheel(x, y, d * dir).await?;
            left -= d;
            sent += d * dir;
            tokio::time::sleep(Duration::from_millis(st.rng.random_range(20..=60))).await;
        }
        Ok(sent)
    }

    /// Scroll the page by `by` px (positive = down) with wheel events at the cursor.
    pub(crate) async fn wheel_scroll(&self, by: i64) -> Result<()> {
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        self.ensure_positioned(st).await?;
        self.wheel_scroll_locked(st, by).await
    }

    async fn wheel_scroll_locked(&self, st: &mut CursorState, by: i64) -> Result<()> {
        let mut remaining = by;
        while remaining != 0 {
            remaining -= self.burst(st, remaining).await?;
            if remaining == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(st.rng.random_range(150..=600))).await;
            // Sometimes a small correction back, which is then scrolled again (the net distance is unchanged).
            if remaining.abs() >= 300 && st.rng.random::<f64>() < 0.12 {
                let back = st.rng.random_range(30..=90) * -remaining.signum();
                let (x, y) = st.origin;
                self.wheel(x, y, back).await?;
                remaining -= back;
                tokio::time::sleep(Duration::from_millis(st.rng.random_range(150..=400))).await;
            }
        }
        // Let the compositor finish the last animation frame before callers read positions.
        tokio::time::sleep(Duration::from_millis(120)).await;
        Ok(())
    }

    /// Scroll to the bottom with wheel bursts; re-checks the page height each burst (infinite scroll).
    pub(crate) async fn wheel_scroll_to_bottom(&self) -> Result<()> {
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        self.ensure_positioned(st).await?;
        let mut stalled = 0;
        for _ in 0..400 {
            let before = self
                .page()
                .evaluate("return window.scrollY", None)
                .await?
                .as_f64()
                .unwrap_or(0.0);
            let more = self.page().evaluate("return !(Math.abs(document.body.scrollHeight - (window.innerHeight + window.scrollY)) <= 3)", None).await?;
            if more != serde_json::Value::Bool(true) {
                break;
            }
            let step = st.rng.random_range(300..=700);
            self.wheel_scroll_locked(st, step).await?;
            let after = self
                .page()
                .evaluate("return window.scrollY", None)
                .await?
                .as_f64()
                .unwrap_or(0.0);
            stalled = if (after - before).abs() < 1.0 {
                stalled + 1
            } else {
                0
            };
            if stalled >= 5 {
                break;
            }
        }
        Ok(())
    }

    /// Hover the element like a person, then scroll it with the wheel.
    pub(crate) async fn wheel_scroll_element(
        &self,
        el: &crate::element::Element,
        by: i64,
    ) -> Result<()> {
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        self.move_to_locked(st, Target::Element(el), MoveOpts::default())
            .await?;
        self.wheel_scroll_locked(st, by).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_deltas_are_eased_around_100() {
        for ticks in 3..=8 {
            let d: Vec<i64> = (0..ticks).map(|t| tick_delta(t, ticks)).collect();
            assert!(d.iter().all(|v| (60..=140).contains(v)), "{d:?}");
            let mid = d[ticks / 2];
            assert!(
                mid >= d[0] && mid >= d[ticks - 1],
                "envelope peaks in the middle: {d:?}"
            );
        }
    }
}
