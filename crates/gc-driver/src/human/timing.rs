//! Randomised waits and small samplers shared by the human modules.

use super::curve::normal;
use rand::Rng;
use std::time::Duration;

/// Python: `random_natural_sleep` — `randint(170, 280)` ms.
pub fn natural_sleep_ms<R: Rng + ?Sized>(rng: &mut R) -> u64 {
    rng.random_range(170..=280)
}

pub async fn natural_sleep<R: Rng + ?Sized>(rng: &mut R) {
    tokio::time::sleep(Duration::from_millis(natural_sleep_ms(rng))).await;
}

/// Python: `random.uniform(0.8, 1.4)` seconds after scrolling an element into view.
pub fn scroll_settle<R: Rng + ?Sized>(rng: &mut R) -> Duration {
    Duration::from_secs_f64(rng.random_range(0.8..1.4))
}

/// Python: `generate_random_string(length)` — ASCII letters.
pub fn random_letters<R: Rng + ?Sized>(rng: &mut R, len: usize) -> String {
    (0..len)
        .map(|_| {
            let c = rng.random_range(0..52u8);
            (if c < 26 { b'a' + c } else { b'A' + c - 26 }) as char
        })
        .collect()
}

/// A log-normal factor with median 1 (so `mean * factor` keeps `mean` as the typical value).
pub fn lognormal_factor<R: Rng + ?Sized>(rng: &mut R, sigma: f64) -> f64 {
    if sigma <= 0.0 {
        1.0
    } else {
        normal(rng, 0.0, sigma).exp()
    }
}

/// Reading pause for `chars` characters of page text: ~1500 characters per second-and-a-bit of skimming, scaled by
/// `U(0.6, 1.4)` plus a small base, capped at 6 s.
pub fn reading_pause<R: Rng + ?Sized>(rng: &mut R, chars: usize) -> Duration {
    let secs =
        (chars as f64 / 1500.0 * rng.random_range(0.6..1.4)).min(6.0) + rng.random_range(0.2..0.8);
    Duration::from_secs_f64(secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand_chacha::ChaCha8Rng;

    #[test]
    fn natural_sleep_range_and_letters() {
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        assert!((0..1000)
            .map(|_| natural_sleep_ms(&mut rng))
            .all(|m| (170..=280).contains(&m)));
        let s = random_letters(&mut rng, 32);
        assert!(s.len() == 32 && s.chars().all(|c| c.is_ascii_alphabetic()));
    }

    #[test]
    fn reading_pause_scales_and_is_capped() {
        let mut rng = ChaCha8Rng::seed_from_u64(2);
        let short = reading_pause(&mut rng, 100).as_secs_f64();
        let long = reading_pause(&mut rng, 1_000_000).as_secs_f64();
        assert!(short < 1.2 && long <= 6.8 && long > 3.0, "{short} {long}");
    }

    #[test]
    fn lognormal_median_is_one() {
        let mut rng = ChaCha8Rng::seed_from_u64(3);
        let mut v: Vec<f64> = (0..10001)
            .map(|_| lognormal_factor(&mut rng, 0.35))
            .collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert!((v[5000] - 1.0).abs() < 0.03);
        assert_eq!(lognormal_factor(&mut rng, 0.0), 1.0);
    }
}
