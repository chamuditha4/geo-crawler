//! Mouse trajectories. Python: `human_curve_generator.py` (`HumanizeMouseTrajectory`, `BezierCalculator`) and the
//! `pytweening` easing functions it uses.

use rand::Rng;

/// The five easing functions Python picks from (`calculate_and_randomize.py`), as in `pytweening`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tween {
    EaseInOutQuad,
    EaseOutQuad,
    EaseInOutSine,
    EaseInOutCubic,
    EaseInOutQuint,
}

/// Python's `tween_options` list, in order.
pub const TWEENS: [Tween; 5] = [
    Tween::EaseInOutQuad,
    Tween::EaseOutQuad,
    Tween::EaseInOutSine,
    Tween::EaseInOutCubic,
    Tween::EaseInOutQuint,
];

impl Tween {
    /// `pytweening.<name>(t)` for `t` in `[0, 1]`.
    pub fn apply(self, t: f64) -> f64 {
        match self {
            Tween::EaseInOutQuad => {
                let n = t * 2.0;
                if n < 1.0 {
                    0.5 * n * n
                } else {
                    let n = n - 1.0;
                    -0.5 * (n * (n - 2.0) - 1.0)
                }
            }
            Tween::EaseOutQuad => -t * (t - 2.0),
            Tween::EaseInOutSine => -0.5 * ((std::f64::consts::PI * t).cos() - 1.0),
            Tween::EaseInOutCubic => {
                let n = 2.0 * t;
                if n < 1.0 {
                    0.5 * n * n * n
                } else {
                    let n = n - 2.0;
                    0.5 * (n * n * n + 2.0)
                }
            }
            Tween::EaseInOutQuint => {
                let n = 2.0 * t;
                if n < 1.0 {
                    0.5 * n.powi(5)
                } else {
                    let n = n - 2.0;
                    0.5 * (n.powi(5) + 2.0)
                }
            }
        }
    }
}

/// Everything that shapes one trajectory (Python: the kwargs of `HumanizeMouseTrajectory`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurveParams {
    pub offset_boundary_x: i64,
    pub offset_boundary_y: i64,
    pub knots_count: usize,
    pub distortion_mean: f64,
    pub distortion_st_dev: f64,
    pub distortion_frequency: f64,
    pub tween: Tween,
    pub target_points: usize,
}

/// `numpy.random.normal(mean, sd)` (Box–Muller).
pub fn normal<R: Rng + ?Sized>(rng: &mut R, mean: f64, sd: f64) -> f64 {
    let u1: f64 = 1.0 - rng.random::<f64>(); // (0, 1]
    let u2: f64 = rng.random::<f64>();
    mean + sd * (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
}

/// Row `n` of Pascal's triangle in `f64` (no factorials, so no overflow however many control points).
fn binomials(n: usize) -> Vec<f64> {
    let mut row = vec![1.0f64];
    for k in 1..=n {
        let prev = row[k - 1];
        row.push(prev * (n - k + 1) as f64 / k as f64);
    }
    row
}

/// Python: `BezierCalculator.calculate_points_in_curve(n, points)` — `n` points (`t = i / (n - 1)`) of the Bézier
/// curve through the control points, via Bernstein polynomials.
pub fn bezier_points(n: usize, control: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let deg = control.len() - 1;
    let c = binomials(deg);
    (0..n)
        .map(|i| {
            let t = if n > 1 {
                i as f64 / (n - 1) as f64
            } else {
                0.0
            };
            let (mut x, mut y) = (0.0, 0.0);
            for (k, p) in control.iter().enumerate() {
                let b = c[k] * t.powi(k as i32) * (1.0 - t).powi((deg - k) as i32);
                x += p.0 * b;
                y += p.1 * b;
            }
            (x, y)
        })
        .collect()
}

/// `numpy.random.choice(range(lo, hi))` with Python's fall-back to the lower bound for an empty range.
fn knot<R: Rng + ?Sized>(rng: &mut R, lo: f64, hi: f64) -> f64 {
    let (lo, hi) = (lo.trunc() as i64, hi.trunc() as i64);
    if lo < hi {
        rng.random_range(lo..hi) as f64
    } else {
        lo as f64
    }
}

/// Python: `HumanizeMouseTrajectory(from, to, **params).points` — knots, Bézier, y-only distortion, tween resample.
/// The first and last point are exactly `from` and `to`.
pub fn generate_curve<R: Rng + ?Sized>(
    rng: &mut R,
    from: (f64, f64),
    to: (f64, f64),
    p: &CurveParams,
) -> Vec<(f64, f64)> {
    let (ox, oy) = (p.offset_boundary_x as f64, p.offset_boundary_y as f64);
    let left = from.0.min(to.0) - ox;
    let right = from.0.max(to.0) + ox;
    let down = from.1.min(to.1) - oy;
    let up = from.1.max(to.1) + oy;
    // Internal knots: uniform integer points inside the (widened) bounding box.
    let knots_x: Vec<f64> = (0..p.knots_count).map(|_| knot(rng, left, right)).collect();
    let knots_y: Vec<f64> = (0..p.knots_count).map(|_| knot(rng, down, up)).collect();
    let mut control = vec![from];
    control.extend(knots_x.into_iter().zip(knots_y));
    control.push(to);
    let count = (from.0 - to.0).abs().max((from.1 - to.1).abs()).max(2.0) as usize;
    let points = bezier_points(count, &control);
    // Distortion: y only, interior points only.
    let last = points.len() - 1;
    let distorted: Vec<(f64, f64)> = points
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| {
            if i == 0 || i == last {
                (x, y)
            } else {
                let d = if rng.random::<f64>() < p.distortion_frequency {
                    normal(rng, p.distortion_mean, p.distortion_st_dev)
                } else {
                    0.0
                };
                (x, y + d)
            }
        })
        .collect();
    // Tween resample to `target_points` (index = int(tween(i / (n - 1)) * (len - 1))).
    let tp = p.target_points.max(2);
    (0..tp)
        .map(|i| {
            let idx = (p.tween.apply(i as f64 / (tp - 1) as f64) * last as f64) as usize;
            distorted[idx.min(last)]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand_chacha::ChaCha8Rng;
    use serde_json::Value;

    fn golden() -> Value {
        serde_json::from_str(include_str!("../../../../tests/fixtures/human_golden.json")).unwrap()
    }

    #[test]
    fn tweens_match_pytweening() {
        let g = golden();
        let ts: Vec<f64> = g["ts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        for (name, tw) in [
            ("easeInOutQuad", Tween::EaseInOutQuad),
            ("easeOutQuad", Tween::EaseOutQuad),
            ("easeInOutSine", Tween::EaseInOutSine),
            ("easeInOutCubic", Tween::EaseInOutCubic),
            ("easeInOutQuint", Tween::EaseInOutQuint),
        ] {
            for (i, want) in g["tweens"][name].as_array().unwrap().iter().enumerate() {
                let got = tw.apply(ts[i]);
                assert!(
                    (got - want.as_f64().unwrap()).abs() < 1e-12,
                    "{name}({}) = {got}, python {want}",
                    ts[i]
                );
            }
        }
    }

    #[test]
    fn bezier_matches_python_bernstein() {
        for case in golden()["beziers"].as_array().unwrap() {
            let ctrl: Vec<(f64, f64)> = case["control"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap()))
                .collect();
            let got = bezier_points(case["n"].as_u64().unwrap() as usize, &ctrl);
            let want = case["points"].as_array().unwrap();
            assert_eq!(got.len(), want.len());
            for (g, w) in got.iter().zip(want) {
                assert!(
                    (g.0 - w[0].as_f64().unwrap()).abs() < 1e-9
                        && (g.1 - w[1].as_f64().unwrap()).abs() < 1e-9,
                    "{g:?} vs {w}"
                );
            }
        }
    }

    fn params(knots: usize, freq: f64, tp: usize, tween: Tween) -> CurveParams {
        CurveParams {
            offset_boundary_x: 60,
            offset_boundary_y: 60,
            knots_count: knots,
            distortion_mean: 1.0,
            distortion_st_dev: 1.0,
            distortion_frequency: freq,
            tween,
            target_points: tp,
        }
    }

    #[test]
    fn endpoints_are_exact_and_point_count_is_target() {
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        for tw in TWEENS {
            for (from, to) in [
                ((0.0, 0.0), (500.0, 300.0)),
                ((12.5, 700.25), (13.0, 20.0)),
                ((300.0, 300.0), (300.0, 300.0)),
            ] {
                let pts = generate_curve(&mut rng, from, to, &params(4, 0.5, 47, tw));
                assert_eq!(pts.len(), 47);
                assert_eq!(pts[0], from);
                assert_eq!(*pts.last().unwrap(), to);
            }
        }
    }

    #[test]
    fn distortion_only_changes_y() {
        // Same seed with and without distortion: x of every point must be identical, y must differ somewhere.
        let (from, to) = ((10.0, 10.0), (600.0, 400.0));
        let a = generate_curve(
            &mut ChaCha8Rng::seed_from_u64(9),
            from,
            to,
            &params(3, 0.0, 60, Tween::EaseOutQuad),
        );
        let mut p = params(3, 1.0, 60, Tween::EaseOutQuad);
        p.distortion_mean = 5.0;
        let b = generate_curve(&mut ChaCha8Rng::seed_from_u64(9), from, to, &p);
        // Distortion draws consume RNG only after knots, and knots use the same stream, so the base curves agree.
        assert!(
            a.iter().zip(&b).all(|(p, q)| p.0 == q.0),
            "x must be untouched by distortion"
        );
        assert!(a.iter().zip(&b).any(|(p, q)| p.1 != q.1));
        assert_eq!((a[0], *a.last().unwrap()), (b[0], *b.last().unwrap()));
    }

    #[test]
    fn long_curves_do_not_overflow() {
        let mut rng = ChaCha8Rng::seed_from_u64(3);
        let pts = generate_curve(
            &mut rng,
            (0.0, 0.0),
            (30000.0, 20000.0),
            &params(10, 0.5, 100, Tween::EaseInOutCubic),
        );
        assert!(pts.iter().all(|p| p.0.is_finite() && p.1.is_finite()));
    }

    #[test]
    fn normal_has_requested_moments() {
        let mut rng = ChaCha8Rng::seed_from_u64(5);
        let v: Vec<f64> = (0..20000).map(|_| normal(&mut rng, 1.0, 0.5)).collect();
        let m = v.iter().sum::<f64>() / v.len() as f64;
        let sd = (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
        assert!(
            (m - 1.0).abs() < 0.02 && (sd - 0.5).abs() < 0.02,
            "{m} {sd}"
        );
    }
}
