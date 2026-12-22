//! Random curve parameters. Python: `calculate_and_randomize.py::generate_random_curve_parameters`.

use super::curve::{CurveParams, TWEENS};
use rand::Rng;

/// Weighted choice (Python `random.choices(options, weights)`).
pub fn weighted_index<R: Rng + ?Sized>(rng: &mut R, weights: &[f64]) -> usize {
    let total: f64 = weights.iter().sum();
    let mut x = rng.random::<f64>() * total;
    for (i, w) in weights.iter().enumerate() {
        if x < *w {
            return i;
        }
        x -= w;
    }
    weights.len() - 1
}

/// Python: `calculate_step_count(distance)`. Buckets: ≤500 → 40–50, ≤1000 → 50–60, ≤1500 → 60–70, ≤2000 → 70–80,
/// else 80–100 (base 2202). `steps = min + d/base*(max-min)`, times `U(0.9, 1.1)`, floored, clamped to the bucket.
pub fn calculate_step_count<R: Rng + ?Sized>(rng: &mut R, distance: f64) -> usize {
    let (min, max, base) = if distance <= 500.0 {
        (40.0, 50.0, 500.0)
    } else if distance <= 1000.0 {
        (50.0, 60.0, 1000.0)
    } else if distance <= 1500.0 {
        (60.0, 70.0, 1500.0)
    } else if distance <= 2000.0 {
        (70.0, 80.0, 2000.0)
    } else {
        (80.0, 100.0, 2202.0)
    };
    let steps = min + (distance / base) * (max - min);
    let steps = (steps * rng.random_range(0.9..1.1)).floor();
    steps.clamp(min, max) as usize
}

/// Python: `generate_random_curve_parameters(driver, pre_origin, post_destination)` with the viewport passed in.
///
/// Deviation (PARITY.md): Python picks a random tween but then never uses it (`HumanizeMouseTrajectory` reads the
/// kwarg `tweening` while the caller passes `tween=`), so upstream always runs `easeOutQuad`. This uses the
/// intended random tween.
pub fn random_curve_parameters<R: Rng + ?Sized>(
    rng: &mut R,
    viewport: (f64, f64),
    origin: (f64, f64),
    dest: (f64, f64),
    steady: bool,
) -> CurveParams {
    let (vw, vh) = viewport;
    let (min_w, max_w, min_h, max_h) = (vw * 0.15, vw * 0.85, vh * 0.15, vh * 0.85);
    let tween = TWEENS[rng.random_range(0..TWEENS.len())];
    let ranges = [20..45, 45..75, 75..100];
    // Weights exactly as upstream, including the 15 (not 0.15): the third bucket dominates.
    let offset = |rng: &mut R| {
        let r = ranges[weighted_index(rng, &[0.2, 0.65, 15.0])].clone();
        rng.random_range(r)
    };
    let mut offset_boundary_x = offset(rng);
    let mut offset_boundary_y = offset(rng);
    let mut knots_count = 1 + weighted_index(
        rng,
        &[0.15, 0.36, 0.17, 0.12, 0.08, 0.04, 0.03, 0.02, 0.015, 0.005],
    );
    let mut distortion_mean = rng.random_range(80..110) as f64 / 100.0;
    let mut distortion_st_dev = rng.random_range(85..110) as f64 / 100.0;
    let mut distortion_frequency = rng.random_range(25..70) as f64 / 100.0;
    let distance = ((dest.0 - origin.0).powi(2) + (dest.1 - origin.1).powi(2)).sqrt();
    let target_points = calculate_step_count(rng, distance);
    let outside = |p: (f64, f64)| min_w > p.0 || max_w < p.0 || min_h > p.1 || max_h < p.1;
    if outside(origin) || outside(dest) {
        // Near the viewport edge a wide detour would leave the page: stay almost straight.
        offset_boundary_x = 1;
        offset_boundary_y = 1;
        knots_count = 1;
    }
    if steady {
        offset_boundary_x = 10;
        offset_boundary_y = 10;
        distortion_mean = 1.2;
        distortion_st_dev = 1.2;
        distortion_frequency = 1.0;
    }
    CurveParams {
        offset_boundary_x,
        offset_boundary_y,
        knots_count,
        distortion_mean,
        distortion_st_dev,
        distortion_frequency,
        tween,
        target_points,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand_chacha::ChaCha8Rng;

    #[test]
    fn step_count_buckets_at_the_edges() {
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        for (d, lo, hi) in [
            (0.0, 40, 50),
            (500.0, 40, 50),
            (500.1, 50, 60),
            (1000.0, 50, 60),
            (1000.1, 60, 70),
            (1500.0, 60, 70),
            (1500.1, 70, 80),
            (2000.0, 70, 80),
            (2000.1, 80, 100),
            (2202.0, 80, 100),
            (99999.0, 80, 100),
        ] {
            for _ in 0..500 {
                let s = calculate_step_count(&mut rng, d);
                assert!(
                    (lo..=hi).contains(&s),
                    "distance {d}: {s} not in {lo}..={hi}"
                );
            }
        }
        // Scaling inside a bucket: the far end of a bucket is (on average) larger than the near end.
        let mean = |rng: &mut ChaCha8Rng, d: f64| {
            (0..2000)
                .map(|_| calculate_step_count(rng, d) as f64)
                .sum::<f64>()
                / 2000.0
        };
        assert!(mean(&mut rng, 480.0) > mean(&mut rng, 20.0));
    }

    #[test]
    fn offset_and_knot_weights_are_statistically_upstream() {
        let mut rng = ChaCha8Rng::seed_from_u64(42);
        let n = 10_000;
        let (mut b1, mut b2, mut b3) = (0, 0, 0);
        let mut knots = [0usize; 11];
        for _ in 0..n {
            let p = random_curve_parameters(
                &mut rng,
                (1920.0, 1080.0),
                (960.0, 540.0),
                (1000.0, 600.0),
                false,
            );
            match p.offset_boundary_x {
                20..=44 => b1 += 1,
                45..=74 => b2 += 1,
                75..=99 => b3 += 1,
                other => panic!("offset {other}"),
            }
            knots[p.knots_count] += 1;
            assert!(
                (0.80..=1.09).contains(&p.distortion_mean)
                    && (0.85..=1.09).contains(&p.distortion_st_dev)
                    && (0.25..=0.69).contains(&p.distortion_frequency)
            );
        }
        let total = 0.2 + 0.65 + 15.0;
        let f = |c: i32| c as f64 / n as f64;
        assert!((f(b1) - 0.2 / total).abs() < 0.006, "bucket1 {}", f(b1));
        assert!((f(b2) - 0.65 / total).abs() < 0.008, "bucket2 {}", f(b2));
        assert!((f(b3) - 15.0 / total).abs() < 0.012, "bucket3 {}", f(b3));
        let want = [0.15, 0.36, 0.17, 0.12, 0.08, 0.04, 0.03, 0.02, 0.015, 0.005];
        let sum: f64 = want.iter().sum();
        for k in 1..=10 {
            let got = knots[k] as f64 / n as f64;
            assert!(
                (got - want[k - 1] / sum).abs() < 0.015,
                "knots={k}: {got} vs {}",
                want[k - 1] / sum
            );
        }
    }

    #[test]
    fn edges_force_a_straight_path_and_steady_overrides() {
        let mut rng = ChaCha8Rng::seed_from_u64(7);
        for _ in 0..200 {
            // destination outside the 15–85 % zone
            let p = random_curve_parameters(
                &mut rng,
                (1000.0, 800.0),
                (500.0, 400.0),
                (990.0, 400.0),
                false,
            );
            assert_eq!(
                (p.offset_boundary_x, p.offset_boundary_y, p.knots_count),
                (1, 1, 1)
            );
            // origin outside
            let p = random_curve_parameters(
                &mut rng,
                (1000.0, 800.0),
                (5.0, 400.0),
                (500.0, 400.0),
                false,
            );
            assert_eq!(p.knots_count, 1);
            let p = random_curve_parameters(
                &mut rng,
                (1000.0, 800.0),
                (500.0, 400.0),
                (600.0, 450.0),
                true,
            );
            assert_eq!(
                (
                    p.offset_boundary_x,
                    p.offset_boundary_y,
                    p.distortion_mean,
                    p.distortion_st_dev,
                    p.distortion_frequency
                ),
                (10, 10, 1.2, 1.2, 1.0)
            );
        }
    }

    #[test]
    fn every_tween_is_used() {
        let mut rng = ChaCha8Rng::seed_from_u64(11);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..200 {
            seen.insert(format!(
                "{:?}",
                random_curve_parameters(
                    &mut rng,
                    (1000.0, 800.0),
                    (500.0, 400.0),
                    (600.0, 450.0),
                    false
                )
                .tween
            ));
        }
        assert_eq!(
            seen.len(),
            5,
            "upstream bug (always easeOutQuad) is not reproduced"
        );
    }
}
