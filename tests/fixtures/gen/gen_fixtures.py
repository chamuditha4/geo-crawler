"""Generate golden fixtures from the Python reference. Python 3.10.12, botasaurus reference clone.
Run from repo root:  python3 -I tests/fixtures/gen/gen_fixtures.py   (needs PYTHONPATH=reference/botasaurus)
"""
import json, hashlib, os, sys, math

OUT = os.path.join("tests", "fixtures")

CASES = [
    None, True, False, 0, 1, -1, 2**53, 2**63 - 1, 2**64 - 1,
    0.0, -0.0, 1.0, 1.5, 0.1, 0.1 + 0.2, 1e15, 1e16, 1e17, 1.5e16, 123456789012345680.0,
    0.0001, 0.00001, 1.5e-7, 5e-324, 1.7976931348623157e308, 1e22, 1e21, 123456.789e3,
    "", "abc", "https://example.com/a?b=c&d=e", "héllo", "日本語", "😀 astral", "\u2028\u2029",
    "quote\" back\\ slash / nl\n cr\r tab\t bs\b ff\f ctl\x01\x1f del\x7f",
    [], {}, [1, 2, 3], [[]], [{}], {"a": 1}, {"b": 1, "a": 2}, {"z": [1, {"y": None}], "é": "ü"},
    {"url": "https://x.com", "page": 2, "nested": {"k": [1.0, 2.5, "s"]}},
    ["a", "b"], {"1": 1, "10": 2, "2": 3},
]
keys = []
for c in CASES:
    s = json.dumps(c)
    keys.append({"input": c, "dumps": s, "md5": hashlib.md5(s.encode("utf-8")).hexdigest(),
                 "indent4": json.dumps(c, indent=4)})
with open(os.path.join(OUT, "cache_keys.json"), "w", encoding="utf-8") as f:
    json.dump(keys, f)

# ---- output files via the reference implementation ----
sys.path.insert(0, "reference/botasaurus")
import importlib.util
os.makedirs(os.path.join(OUT, "output_py"), exist_ok=True)
rows = [
    {"name": "Alice", "age": 30, "ok": True, "score": 1.5, "tags": ["a", "b"], "meta": {"k": "v"}, "note": None},
    {"name": "Bob, \"B\"", "age": None, "ok": False, "score": 1e16, "extra": "line1\nline2", "url": "https://example.com"},
    {"name": "é😀", "age": 7, "city": ""},
]
with open(os.path.join(OUT, "output_rows.json"), "w", encoding="utf-8") as f:
    json.dump(rows, f)
try:
    from botasaurus import output as o
    d = os.path.join(OUT, "output_py") + "/"
    o.set_output_directory(d)
    o.write_json(rows, "rows.json", False)
    o.write_csv(rows, "rows.csv", False)
    o.write_excel(rows, "rows.xlsx", False)
    o.write_csv(5, "scalar.csv", False)
    o.write_csv([], "empty.csv", False)
    o.write_json({"a": [1, 2.5, "é"]}, "obj.json", False)
    print("reference output written")
except Exception as e:  # reference needs optional deps
    print("reference output NOT generated:", repr(e))

# ---- a cache folder written by the Python reference Cache ----
try:
    from botasaurus.cache import Cache
    Cache.set_cache_directory(os.path.join(OUT, "cache_py"))
    Cache.put("scrape_x", {"url": "https://x.com", "page": 2}, {"title": "Ünï", "n": 1.5})
    Cache.put("scrape_x", "plain", None)
    print("reference cache written:", Cache.hash({"url": "https://x.com", "page": 2}))
except Exception as e:
    print("reference cache NOT generated:", repr(e))
