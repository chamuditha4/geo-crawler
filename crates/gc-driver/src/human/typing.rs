//! Human typing (our extension, CLAUDE.md §4.4.5). Real `rawKeyDown` → `char` → `keyUp` sequences with key codes,
//! Shift for capitals and symbols, log-normal delays around a words-per-minute rate, longer pauses after spaces and
//! punctuation, optional "thinking" pauses and QWERTY-neighbour typos that are corrected with Backspace.

use super::cursor::{ClickOpts, Target};
use super::timing::lognormal_factor;
use super::{HumanShared, TypingStyle};
use crate::element::Element;
use gc_utils::Result;
use rand::Rng;
use serde_json::json;
use std::time::Duration;

/// One physical key on a US layout.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub key: String,
    pub code: String,
    pub vk: i64,
    pub shift: bool,
    pub text: String,
}

/// `(unshifted, shifted, code, windowsVirtualKeyCode)` for the non-letter keys.
const SYMBOLS: &[(char, char, &str, i64)] = &[
    ('`', '~', "Backquote", 192),
    ('1', '!', "Digit1", 49),
    ('2', '@', "Digit2", 50),
    ('3', '#', "Digit3", 51),
    ('4', '$', "Digit4", 52),
    ('5', '%', "Digit5", 53),
    ('6', '^', "Digit6", 54),
    ('7', '&', "Digit7", 55),
    ('8', '*', "Digit8", 56),
    ('9', '(', "Digit9", 57),
    ('0', ')', "Digit0", 48),
    ('-', '_', "Minus", 189),
    ('=', '+', "Equal", 187),
    ('[', '{', "BracketLeft", 219),
    (']', '}', "BracketRight", 221),
    ('\\', '|', "Backslash", 220),
    (';', ':', "Semicolon", 186),
    ('\'', '"', "Quote", 222),
    (',', '<', "Comma", 188),
    ('.', '>', "Period", 190),
    ('/', '?', "Slash", 191),
];

/// The key (and whether Shift is needed) that produces `c`; `None` for characters a US keyboard cannot type
/// (those are inserted with `Input.insertText`).
pub fn key_for(c: char) -> Option<Key> {
    if c.is_ascii_lowercase() || c.is_ascii_uppercase() {
        let lower = c.to_ascii_lowercase();
        return Some(Key {
            key: c.to_string(),
            code: format!("Key{}", lower.to_ascii_uppercase()),
            vk: lower.to_ascii_uppercase() as i64,
            shift: c.is_ascii_uppercase(),
            text: c.to_string(),
        });
    }
    if c == ' ' {
        return Some(Key {
            key: " ".into(),
            code: "Space".into(),
            vk: 32,
            shift: false,
            text: " ".into(),
        });
    }
    if c == '\n' {
        return Some(Key {
            key: "Enter".into(),
            code: "Enter".into(),
            vk: 13,
            shift: false,
            text: "\r".into(),
        });
    }
    SYMBOLS
        .iter()
        .find(|(a, b, _, _)| *a == c || *b == c)
        .map(|(a, _, code, vk)| Key {
            key: c.to_string(),
            code: (*code).into(),
            vk: *vk,
            shift: c != *a,
            text: c.to_string(),
        })
}

/// Adjacent keys on a QWERTY keyboard (same case as `c`); empty for non-letters.
pub fn neighbours(c: char) -> Vec<char> {
    const ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
    let at = |row: usize, idx: isize| -> Option<char> {
        if idx < 0 {
            None
        } else {
            ROWS[row].chars().nth(idx as usize)
        }
    };
    let lower = c.to_ascii_lowercase();
    let mut out = Vec::new();
    for (r, row) in ROWS.iter().enumerate() {
        let Some(i) = row.find(lower) else { continue };
        let i = i as isize;
        out.extend(at(r, i - 1));
        out.extend(at(r, i + 1));
        // Rows are staggered by half a key: a key touches two keys in the row above (`i`, `i + 1`) and two in
        // the row below (`i - 1`, `i`).
        if r > 0 {
            out.extend(at(r - 1, i));
            out.extend(at(r - 1, i + 1));
        }
        if r < 2 {
            out.extend(at(r + 1, i - 1));
            out.extend(at(r + 1, i));
        }
    }
    out.retain(|n| *n != lower);
    out.sort();
    out.dedup();
    if c.is_ascii_uppercase() {
        out.iter().map(|ch| ch.to_ascii_uppercase()).collect()
    } else {
        out
    }
}

impl HumanShared {
    async fn key_event(
        &self,
        kind: &str,
        k: &Key,
        modifiers: i64,
        text: Option<&str>,
    ) -> Result<()> {
        let mut p = json!({"type": kind, "key": k.key, "code": k.code, "windowsVirtualKeyCode": k.vk, "nativeVirtualKeyCode": k.vk, "modifiers": modifiers});
        if let Some(t) = text {
            p["text"] = json!(t);
            p["unmodifiedText"] = json!(t);
        }
        self.page()
            .send("Input.dispatchKeyEvent", p)
            .await
            .map(|_| ())
    }

    fn shift_key() -> Key {
        Key {
            key: "Shift".into(),
            code: "ShiftLeft".into(),
            vk: 16,
            shift: false,
            text: String::new(),
        }
    }

    /// One full key press: `[Shift down] rawKeyDown, char, keyUp [Shift up]`.
    async fn press_key(&self, k: &Key, hold: Duration) -> Result<()> {
        let m = if k.shift { 8 } else { 0 };
        if k.shift {
            self.key_event("rawKeyDown", &Self::shift_key(), 8, None)
                .await?;
        }
        self.key_event("rawKeyDown", k, m, None).await?;
        if k.key != "Backspace" {
            self.key_event("char", k, m, Some(&k.text)).await?;
        }
        tokio::time::sleep(hold).await;
        self.key_event("keyUp", k, m, None).await?;
        if k.shift {
            self.key_event("keyUp", &Self::shift_key(), 0, None).await?;
        }
        Ok(())
    }

    /// Human typing into `el` (focused with a real click first). Python's `Element.type` is the `Instant` branch.
    pub(crate) async fn type_human(&self, el: &Element, text: &str) -> Result<()> {
        let TypingStyle::Human {
            wpm,
            jitter,
            typo_rate,
            think_pauses,
        } = self.profile.typing.clone()
        else {
            return el.type_text_instant(text).await;
        };
        let mut g = self.state().await;
        let st = g.as_mut().expect("cursor exists");
        // Focus like a person: click the field, then put the caret at the end of what is already there.
        self.click_locked(st, Target::Element(el), ClickOpts::default())
            .await?;
        let _ = el.run_js("(el) => { try { el.setSelectionRange(el.value.length, el.value.length); } catch (e) {} }", None).await;
        let wpm = st
            .rng
            .random_range(*wpm.start()..=*wpm.end().max(wpm.start())) as f64;
        let mean_ms = 60_000.0 / (wpm * 5.0);
        let ms = |v: f64| Duration::from_secs_f64(v.max(0.0) / 1000.0);
        for c in text.chars() {
            let Some(key) = key_for(c) else {
                self.page()
                    .send("Input.insertText", json!({"text": c.to_string()}))
                    .await?;
                tokio::time::sleep(ms(mean_ms * lognormal_factor(&mut st.rng, jitter))).await;
                continue;
            };
            if c.is_ascii_alphabetic() && st.rng.random::<f64>() < typo_rate {
                let near = neighbours(c);
                if !near.is_empty() {
                    let wrong = near[st.rng.random_range(0..near.len())];
                    if let Some(wk) = key_for(wrong) {
                        self.press_key(&wk, ms(st.rng.random_range(35.0..95.0)))
                            .await?;
                        tokio::time::sleep(ms(st.rng.random_range(120.0..350.0))).await;
                        let bs = Key {
                            key: "Backspace".into(),
                            code: "Backspace".into(),
                            vk: 8,
                            shift: false,
                            text: String::new(),
                        };
                        self.press_key(&bs, ms(st.rng.random_range(35.0..95.0)))
                            .await?;
                        tokio::time::sleep(ms(st.rng.random_range(60.0..160.0))).await;
                    }
                }
            }
            // `interval` is measured from this key-down to the next one: the key is held for part of it.
            let mut interval = mean_ms * lognormal_factor(&mut st.rng, jitter);
            interval += match c {
                ' ' => st.rng.random_range(30.0..120.0),
                ',' | '.' | ';' | ':' | '!' | '?' => st.rng.random_range(80.0..220.0),
                '\n' => st.rng.random_range(200.0..500.0),
                _ => 0.0,
            };
            if think_pauses && st.rng.random::<f64>() < 0.02 {
                interval += st.rng.random_range(400.0..1200.0);
            }
            let hold = st.rng.random_range(35.0..95.0_f64).min(interval * 0.8);
            let started = std::time::Instant::now();
            self.press_key(&key, ms(hold)).await?;
            // CDP round trips are part of the interval, not on top of it.
            let delay = interval - started.elapsed().as_secs_f64() * 1000.0;
            tokio::time::sleep(ms(delay)).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_carry_codes_and_shift() {
        let a = key_for('a').unwrap();
        assert_eq!((a.code.as_str(), a.vk, a.shift), ("KeyA", 65, false));
        let capital = key_for('Q').unwrap();
        assert_eq!(
            (
                capital.code.as_str(),
                capital.vk,
                capital.shift,
                capital.key.as_str()
            ),
            ("KeyQ", 81, true, "Q")
        );
        let bang = key_for('!').unwrap();
        assert_eq!(
            (bang.code.as_str(), bang.vk, bang.shift),
            ("Digit1", 49, true)
        );
        let one = key_for('1').unwrap();
        assert!(!one.shift);
        assert_eq!(key_for('?').unwrap().code, "Slash");
        assert_eq!(key_for(' ').unwrap().vk, 32);
        assert_eq!(key_for('\n').unwrap().text, "\r");
        assert!(key_for('é').is_none() && key_for('😀').is_none());
        for c in "abcXYZ0123456789!@#$%^&*()_+-=[]{}\\|;:'\",<.>/?`~ ".chars() {
            assert!(key_for(c).is_some(), "{c:?}");
        }
    }

    #[test]
    fn qwerty_neighbours() {
        let n = neighbours('g');
        for want in ['f', 'h', 't', 'y', 'v', 'b'] {
            assert!(n.contains(&want), "g should touch {want}: {n:?}");
        }
        assert!(!n.contains(&'g') && !n.contains(&'p'));
        assert!(neighbours('Q').iter().all(|c| c.is_ascii_uppercase()));
        assert!(neighbours('1').is_empty());
        let a = neighbours('a');
        assert!(a.contains(&'s') && a.contains(&'q') && a.contains(&'z') && !a.contains(&'a'));
    }
}
