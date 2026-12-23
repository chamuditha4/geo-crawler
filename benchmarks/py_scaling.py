"""Scaling benchmark (Python side): same workloads as examples/bench_scaling.rs. Prints one JSON object.
Usage: python3 benchmarks/py_scaling.py <bench_server port>   (requests 2.31, beautifulsoup4 with html.parser)"""
import json, sys, time
from concurrent.futures import ThreadPoolExecutor
import requests
from bs4 import BeautifulSoup

def median(v):
    v = sorted(v)
    return v[len(v) // 2]

url = f"http://127.0.0.1:{sys.argv[1]}/"
out = {"requests": [], "parse": []}
for n in [100, 500, 1000, 2000, 5000]:
    runs = []
    for _ in range(5):
        s = requests.Session()
        t = time.perf_counter()
        with ThreadPoolExecutor(50) as ex:
            ok = sum(r == 200 for r in ex.map(lambda _: s.get(url).status_code, range(n)))
        assert ok == n
        runs.append(time.perf_counter() - t)
    out["requests"].append([n, median(runs)])
row = '<div class="item"><a class="t" href="/p/1">Product one</a><span class="price">$12.50</span><p>Contact sales@example.com or call 555-0100</p></div>'
for n in [100, 250, 500, 1000, 2000]:
    html = "<html><head><title>List</title></head><body>" + row * n + "</body></html>"
    runs = []
    for _ in range(7):
        t = time.perf_counter()
        s = BeautifulSoup(html, "html.parser")
        assert len(s.select(".item .t")) + len(s.select(".price")) == 2 * n
        runs.append(time.perf_counter() - t)
    out["parse"].append([n, median(runs)])
print(json.dumps(out))
