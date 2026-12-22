"""Golden values from the REAL Python humancursor (reference/botasaurus/botasaurus_humancursor) and pytweening.
Python 3.10.12, pytweening 1.2.0, numpy 1.26.4. Run from the repo root:  python3 tests/fixtures/gen/gen_human.py
"""
import importlib.util, json, math, pytweening

spec = importlib.util.spec_from_file_location("hcg", "reference/botasaurus/botasaurus_humancursor/src/botasaurus_humancursor/human_curve_generator.py")
hcg = importlib.util.module_from_spec(spec); spec.loader.exec_module(hcg)

ts = [0.0, 0.01, 0.1, 0.25, 0.3333333333333333, 0.5, 0.6, 0.75, 0.9, 0.99, 1.0]
tweens = {}
for name in ["easeInOutQuad", "easeOutQuad", "easeInOutSine", "easeInOutCubic", "easeInOutQuint"]:
    tweens[name] = [getattr(pytweening, name)(t) for t in ts]

beziers = []
for ctrl, n in [([(0, 0), (100, 50), (200, 0)], 10), ([(5, 5), (80, 300), (300, 20), (400, 400)], 25),
                ([(0, 0), (10, 10)], 2), ([(10, 20), (50, 100), (-30, 40), (200, 220), (100, 0), (300, 300)], 40)]:
    pts = hcg.BezierCalculator.calculate_points_in_curve(n, [tuple(c) for c in ctrl])
    beziers.append({"control": ctrl, "n": n, "points": [list(p) for p in pts]})

json.dump({"ts": ts, "tweens": tweens, "beziers": beziers}, open("tests/fixtures/human_golden.json", "w"), indent=1)
print("ok")
