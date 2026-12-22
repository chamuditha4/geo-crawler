//! Human behaviour (Phase 6b). Python: the `botasaurus_humancursor` package + `with_human_mode` in `driver_utils.py`,
//! plus our extensions (CLAUDE.md §4.4.5): keyboard typing, wheel scrolling, idle jitter, reading pauses, click
//! hesitation and a deterministic seed.
//!
//! - [`curve`], [`params`]: trajectory maths (`human_curve_generator.py`, `calculate_and_randomize.py`).
//! - [`cursor`]: the `WebCursor` (move, click, press/release, drag, scroll bars, overlay, screenX fix).
//! - [`typing`], [`scroll`], [`timing`]: the extensions.

pub mod cursor;
pub mod curve;
pub mod params;
pub mod scroll;
pub mod timing;
pub mod typing;

use crate::tab::Tab;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use std::time::Instant;
use tokio::sync::{Mutex, MutexGuard};

pub use cursor::{ClickOpts, MoveOpts, ReleaseCondition, Target};

/// How text is typed (only in human mode).
#[derive(Debug, Clone, PartialEq)]
pub enum TypingStyle {
    /// Python: one instant `char` event per character.
    Instant,
    /// Real `keyDown`/`char`/`keyUp` sequences with log-normal delays around a words-per-minute rate.
    Human {
        /// Words per minute is drawn from this range once per `type` call (5 characters = 1 word).
        wpm: RangeInclusive<u32>,
        /// Sigma of the log-normal inter-key delay (0 = metronome, 0.35 = natural).
        jitter: f64,
        /// Probability per letter of hitting an adjacent QWERTY key first and correcting it (`0.0..=0.03`).
        typo_rate: f64,
        /// Occasional longer pauses, as if thinking.
        think_pauses: bool,
    },
}

impl TypingStyle {
    /// Sensible human defaults: 180–320 wpm, jitter 0.35, 1 % typos, think pauses.
    pub fn human() -> Self {
        TypingStyle::Human {
            wpm: 180..=320,
            jitter: 0.35,
            typo_rate: 0.01,
            think_pauses: true,
        }
    }
}

/// How the page is scrolled (only in human mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollStyle {
    /// Python: `window.scrollBy({behavior: 'smooth'})`.
    JsSmooth,
    /// Real `mouseWheel` events at the cursor: bursts of ticks with pauses, sometimes scrolling back a little.
    Wheel,
}

/// What the mouse does while the scraper waits (only in human mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleStyle {
    /// Python: nothing.
    None,
    /// Small, occasional, curved moves (3–15 px).
    Jitter,
}

/// Python parity by default; every field is opt-in. Active only while human mode is on.
#[derive(Debug, Clone, PartialEq)]
pub struct HumanProfile {
    pub typing: TypingStyle,
    pub scrolling: ScrollStyle,
    pub idle: IdleStyle,
    /// After `get()` finishes, pause in proportion to the page's text length (capped).
    pub reading_pause: bool,
    /// Sometimes overshoot the target by a few pixels and correct before clicking.
    pub click_hesitation: bool,
    /// Pause between consecutive `mouseMoved` events (ms, inclusive range); `None` = back to back like Python.
    pub event_interval_ms: Option<(u64, u64)>,
    /// Deterministic randomness (`ChaCha8`) for reproducible tests; `None` = OS entropy.
    pub seed: Option<u64>,
}

impl HumanProfile {
    /// Exactly Python's behaviour (the default).
    pub fn parity() -> Self {
        HumanProfile {
            typing: TypingStyle::Instant,
            scrolling: ScrollStyle::JsSmooth,
            idle: IdleStyle::None,
            reading_pause: false,
            click_hesitation: false,
            event_interval_ms: None,
            seed: None,
        }
    }

    /// Everything on: keyboard typing, wheel scrolling, idle jitter, reading pauses, hesitation, 125 Hz-ish moves.
    pub fn human() -> Self {
        HumanProfile {
            typing: TypingStyle::human(),
            scrolling: ScrollStyle::Wheel,
            idle: IdleStyle::Jitter,
            reading_pause: true,
            click_hesitation: true,
            event_interval_ms: Some((3, 9)),
            seed: None,
        }
    }

    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = Some(seed);
        self
    }
}

impl Default for HumanProfile {
    fn default() -> Self {
        Self::parity()
    }
}

/// Python: `WebCursor` state (`origin_coordinates`, `_dot_name`, `_show_cursor_movements`) + our RNG.
pub(crate) struct CursorState {
    pub dot_name: String,
    pub origin: (f64, f64),
    pub show: bool,
    pub rng: ChaCha8Rng,
    pub last_idle: Instant,
}

/// Shared by a `Driver` and every `Tab`/`Element` it hands out, so `Element::click()` can honour human mode.
pub struct HumanShared {
    pub(crate) enabled: AtomicBool,
    pub(crate) profile: HumanProfile,
    pub(crate) show_default: bool,
    /// The top-level page tab: all mouse/keyboard events are dispatched here, with top-level coordinates.
    /// (Stored without its own `human` link, so there is no reference cycle.)
    page: RwLock<Tab>,
    state: Mutex<Option<CursorState>>,
}

impl HumanShared {
    pub(crate) fn new(profile: HumanProfile, show_default: bool, page: Tab) -> Self {
        HumanShared {
            enabled: AtomicBool::new(false),
            profile,
            show_default,
            page: RwLock::new(page.plain()),
            state: Mutex::new(None),
        }
    }

    pub(crate) fn set_page(&self, tab: &Tab) {
        *self.page.write().unwrap() = tab.plain();
    }

    pub(crate) fn page(&self) -> Tab {
        self.page.read().unwrap().clone()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn profile(&self) -> &HumanProfile {
        &self.profile
    }

    /// Python: the lazy `WebCursor(...)` creation in `enable_human_mode` (random `_dot_name`, origin `[0, 0]`).
    pub(crate) async fn state(&self) -> MutexGuard<'_, Option<CursorState>> {
        let mut g = self.state.lock().await;
        if g.is_none() {
            *g = Some(self.new_state());
        }
        g
    }

    fn new_state(&self) -> CursorState {
        let mut rng = match self.profile.seed {
            Some(s) => ChaCha8Rng::seed_from_u64(s),
            None => ChaCha8Rng::from_os_rng(),
        };
        CursorState {
            dot_name: timing::random_letters(&mut rng, 32),
            origin: (0.0, 0.0),
            show: self.show_default,
            rng,
            last_idle: Instant::now(),
        }
    }

    /// Non-blocking access for idle jitter: `None` when a human action currently owns the mouse or no cursor exists.
    pub(crate) fn try_state(&self) -> Option<MutexGuard<'_, Option<CursorState>>> {
        let g = self.state.try_lock().ok()?;
        g.is_some().then_some(g)
    }
}
