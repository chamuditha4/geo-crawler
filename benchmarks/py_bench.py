"""Python side of BENCHMARKS.md: the same operations as crates/geocrawler/benches/core.rs.
Python 3.10.12, requests 2.31.0, beautifulsoup4 4.12.3 (html.parser). The cl functions are the REAL reference/botasaurus/cl.py.
Usage (repo root):  python3 benchmarks/py_bench.py <port-of-bench_server>
"""
import hashlib, importlib.util, json, os, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

def bench(fn, n=None, min_time=2.0):
    fn()
    n = n or 1
    while True:
        t = time.perf_counter()
        for _ in range(n): fn()
        dt = time.perf_counter() - t
        if dt >= min_time / 4: break
        n *= 4
    runs = []
    for _ in range(5):
        t = time.perf_counter()
        for _ in range(n): fn()
        runs.append((time.perf_counter() - t) / n)
    runs.sort()
    return runs[len(runs) // 2]

def show(name, sec):
    unit, v = ("ns", sec * 1e9) if sec < 1e-6 else ("µs", sec * 1e6) if sec < 1e-3 else ("ms", sec * 1e3)
    print(f"{name:55s} {v:10.2f} {unit}")

key = {"url": "https://example.com/products?page=12", "filters": ["a", "b", "ü"], "n": 3.5}
value = {"title": "A product", "price": 12.5, "tags": ["x", "y", "z"], "rows": [{"i": i, "s": "row"} for i in range(50)]}
tmp = tempfile.mkdtemp()
h = lambda k: hashlib.md5(json.dumps(k).encode()).hexdigest()
os.makedirs(f"{tmp}/bench_fn")
json.dump(value, open(f"{tmp}/bench_fn/{h(key)}.json", "w"))
os.makedirs(f"{tmp}/bench_put")

def get_hit():
    with open(f"{tmp}/bench_fn/{h(key)}.json") as f: return json.load(f)
def has_miss(): return os.path.isfile(f"{tmp}/bench_fn/{h('nope')}.json")
cnt = [0]
def put():
    cnt[0] += 1
    with open(f"{tmp}/bench_put/{h({'k': cnt[0]})}.json", "w") as f: json.dump({"v": 1}, f)
for i in range(0, 1000, 2):
    os.makedirs(f"{tmp}/bench_many", exist_ok=True); json.dump(1, open(f"{tmp}/bench_many/{h({'item': i})}.json", "w"))
keys = [{"item": i} for i in range(1000)]
def has_many():
    with ThreadPoolExecutor(16) as ex:
        return sum(ex.map(lambda k: os.path.isfile(f"{tmp}/bench_many/{h(k)}.json"), keys))

show("cache/hash (json.dumps + md5)", bench(lambda: h(key)))
show("cache/get (hit, file)", bench(get_hit))
show("cache/has (miss)", bench(has_miss))
show("cache/put (small)", bench(put))
show("cache_batch/has x1000 (16 threads, half hit)", bench(has_many, min_time=1.0))

from bs4 import BeautifulSoup
row = '<div class="item"><a class="t" href="/p/1">Product one</a><span class="price">$12.50</span><p>Contact sales@example.com or call 555-0100</p></div>'
html = "<html><head><title>List</title></head><body>" + row * 500 + "</body></html>"
def parse():
    s = BeautifulSoup(html, "html.parser")
    return len(s.select(".item .t")) + len(s.select(".price"))
show("parsing/soupify + select 500 items (bs4 html.parser)", bench(parse, min_time=2.0))

spec = importlib.util.spec_from_file_location("cl", "reference/botasaurus/botasaurus/cl.py"); cl = importlib.util.module_from_spec(spec); spec.loader.exec_module(cl)
text = "Contact sales@example.com, support@example.org or visit https://example.com/a?b=1 and http://example.net. Prices: 12.50, 1,299 and 7."
show("cl/extract_emails", bench(lambda: cl.extract_emails(text)))
show("cl/extract_links", bench(lambda: cl.extract_links(text)))
show("cl/extract_numbers", bench(lambda: cl.extract_numbers(text)))
show("cl/snakecase", bench(lambda: cl.snakecase("getHTTPResponse2xx Mixed-Case_and spaces")))

if len(sys.argv) > 1:
    import requests
    url = f"http://127.0.0.1:{sys.argv[1]}/"
    s = requests.Session()
    show("request/1 sequential GET (requests.Session, keep-alive)", bench(lambda: s.get(url).status_code, min_time=2.0))
    def many():
        sess = requests.Session()
        with ThreadPoolExecutor(50) as ex:
            return sum(r == 200 for r in ex.map(lambda _: sess.get(url).status_code, range(1000)))
    show("request/1000 GETs, 50 threads (requests)", bench(many, min_time=3.0))
