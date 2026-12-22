# Benchmarks

Measured on one machine, back to back, no other load: 8 logical CPUs, Linux 6.8, Rust release profile
(`cargo bench -p geocrawler --bench core`, criterion 0.5, medians), Python 3.10.12 (`python3 benchmarks/py_bench.py <port>`).
Rust and Python hit the **same** local server (`examples/bench_server.rs`, 2 KB body) for the request rows.

## What is and is not compared (read this before quoting a number)
- **Cache**: the Python column re-implements the same operations (`json.dumps` + md5 key, one JSON file per entry, the
  same folder layout) with plain `json`/`os`; it is *not* botasaurus' `Cache` class (importing it needs its whole stack).
- **Parsing**: Rust `scraper` (html5ever) vs `beautifulsoup4` with the pure-Python `html.parser` (lxml is not installed here;
  with lxml bs4 would be faster, still slower than html5ever + a native selector engine).
- **cl**: the Python column is the **real** `reference/botasaurus/botasaurus/cl.py`.
- **Requests**: Rust `Request` (wreq, Chrome-identical TLS/HTTP2 on plain HTTP here, so no TLS cost) vs Python `requests`
  (not `botasaurus_requests`, which needs a Go shared library that is not available here). Loopback only: **no network
  latency is included**, so these show client overhead, not what you will see against the internet.
- Browser work is not benchmarked: Rust does not make Chrome render faster (CLAUDE.md §10).

## Results

| Benchmark | Rust | Python | Result |
|---|---:|---:|---|
| cache key (`json.dumps` + md5) | 1.72 µs | 4.18 µs | Rust 2.4× faster |
| cache `get` (hit, one file) | 58 µs | 46.7 µs | **Python 1.2× faster** |
| cache `has` (miss) | 3.0 µs | 4.0 µs | Rust 1.3× faster |
| cache `put` (small, atomic temp+rename) | 87 µs | 56.2 µs (in-place write) | **Python 1.5× faster** |
| cache `has` × 1000, parallel (half hit) | 4.33 ms | 32.9 ms (16 threads) | Rust 7.6× faster |
| soupify + select, 500 items (~60 KB) | 2.16 ms | 97.4 ms | Rust 45× faster |
| `cl.extract_emails` | 0.28 µs | 4.77 µs | Rust 17× |
| `cl.extract_links` | 0.42 µs | 2.74 µs | Rust 6.5× |
| `cl.extract_numbers` | 0.90 µs | 6.77 µs | Rust 7.5× |
| `cl.snakecase` | 3.02 µs | 20.2 µs | Rust 6.7× |
| 1 sequential GET (2 KB, keep-alive) | 90 µs | 639 µs | Rust 7× |
| 1000 GETs, 50 in flight | 27.1 ms (36.9 K req/s) | 876 ms (1.1 K req/s) | Rust 32× |

## Honest reading
- Where Rust wins big it is **CPU work** (parsing, regex-style cleaning, HTTP client overhead) and **concurrency**
  (thousands of in-flight requests on a few threads, no GIL).
- A **single** cache hit/put is still slightly slower than Python's. First version: every call hopped to tokio's
  blocking pool (~40 µs) and single `has`/`put` were 2× slower. Now entries ≤ 32 KB are stat'ed/read/written inline
  (a few µs; larger ones and all directory scans/batches still use `tokio::fs`), which moved `has` from 9.2 → 3.0 µs and
  `put` from 108 → 87 µs. What remains is deliberate: `put` writes a temp file and renames it (Ctrl-C never leaves a
  half-written entry; Python writes in place), and `get` parses into an order-preserving map (needed for Python-identical
  cache keys/output).
- Numbers vary ±10 % between runs; the cache and request rows touch the filesystem / loopback.
