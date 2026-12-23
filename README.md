# geo-crawler

A Rust port of the Python scraping framework [Botasaurus](https://github.com/omkarcloud/botasaurus), with the same public
features and the same names, plus three additions:

- **Speed** – async orchestration on tokio (no GIL, no Node sidecar), fast parsing and caching.
- **Stealth hardening** – WebRTC IP-leak blocking, no JS-patch fingerprints, timezone/locale that follow the proxy.
- **Proxy Timeline** – proxy scheduling, rotation and health tracking over time, with a replayable log of every proxy decision.

It can be used from Rust (`use geocrawler::prelude::*;`) or from Python (`from geocrawler import browser, request, task, Driver`).

> Status: all nine phases of the plan in [CLAUDE.md](CLAUDE.md) are implemented. What is and is not done, phase by phase, is in
> [PROGRESS.md](PROGRESS.md); every deliberate difference from Python is in [PARITY.md](PARITY.md); measured numbers are in
> [BENCHMARKS.md](BENCHMARKS.md).

## Contents

- [What is in the box](#what-is-in-the-box)
- [Install and build](#install-and-build)
- [Quick start (Rust)](#quick-start-rust)
- [Quick start (Python)](#quick-start-python)
- [Scraper options](#scraper-options)
- [Driver, Cloudflare and human behaviour](#driver-cloudflare-and-human-behaviour)
- [Stealth and proxies](#stealth-and-proxies)
- [Requests, sitemaps and utilities](#requests-sitemaps-and-utilities)
- [Cache and output files](#cache-and-output-files)
- [Server, UI and API](#server-ui-and-api)
- [Workspace layout](#workspace-layout)
- [Testing](#testing)
- [Performance: Python vs Rust](#performance-python-vs-rust)
- [Known gaps](#known-gaps)

## What is in the box

| Area | Python Botasaurus | Here |
|---|---|---|
| `@task`, `@request`, `@browser` runners | decorators | builders (`Task`, `Requests`, `Browser`) plus `#[task]`, `#[request]`, `#[browser]` macros, a `blocking` facade, and the Python decorators |
| Browser driver (~200 methods) | `botasaurus-driver` | `gc-cdp` (own CDP client) + `gc-driver` |
| Cloudflare / Turnstile bypass | `solve_cloudflare_captcha.py` | `CloudflareMode::{Off, Auto, FullPageOnly, WidgetOnly, WaitOnly, Manual, AutoThenManual}` |
| Human cursor, typing, scrolling | `botasaurus_humancursor` | same curve/params, plus human typing, wheel scrolling, idle jitter, hesitation, seeded RNG |
| TLS-impersonating HTTP | `botasaurus-requests` | `gc-request` on `wreq` (Chrome/Firefox JA3/JA4 and HTTP/2 fingerprints) |
| Authenticated proxy | `proxy-chain` (Node) | local forwarding proxy in Rust (`gc-proxy`) |
| Cache, output, error logs | `cache.py`, `output.py`, `bt` | byte-compatible with Python's cache folders and output files |
| `cl`, `links`, `sitemap`, `soupify`, `IPUtils`, … | utils | `gc-utils`, `gc-request` |
| Server, UI backend, `botasaurus_api` | `botasaurus_server` | `gc-server` (same REST API; works with the Botasaurus UI and the Python client) |
| Python API | – | `gc-py` (PyO3), same names and signatures |

## Install and build

Requirements: a recent stable Rust toolchain, Chrome/Chromium for browser features, and a C toolchain with `cmake` and `clang`
(BoringSSL, used by `wreq`). Python 3.9+ and [maturin](https://www.maturin.rs/) are needed only for the Python bindings.

```bash
# the Python reference sources are the spec; clone them once (gitignored, never edit them)
mkdir -p reference && cd reference
for r in botasaurus botasaurus-driver botasaurus-requests botasaurus-proxy-authentication; do
  git clone --depth 1 https://github.com/omkarcloud/$r.git
done
cd ..

cargo build --workspace
```

Add it to your own crate through the umbrella crate:

```toml
[dependencies]
geocrawler = { path = "crates/geocrawler" }
tokio = { version = "1", features = ["full"] }
serde_json = "1"
```

If `clang`/`libclang` is not installed system-wide, point `bindgen` at one in an untracked `.cargo/config.toml`
(`LIBCLANG_PATH`, `BINDGEN_EXTRA_CLANG_ARGS`).

## Quick start (Rust)

**`@task`** – plain data in, data out, with cache and parallelism:

```rust
use geocrawler::prelude::*;

async fn scrape_data(data: i64) -> Result<Value> {
    Ok(json!({ "value": data * 2, "label": "é" }))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let task = Task::scraper(scrape_data).cache(true).parallel(2);
    let results = task.run(vec![1, 2, 3]).await?;   // results keep input order
    println!("{results}");
    Ok(())
}
```

**`@browser`** – a real Chrome, one fresh driver per attempt, retries and cache built in:

```rust
use geocrawler::prelude::*;

async fn scrape_heading_task(driver: &Driver, url: String) -> Result<Value> {
    driver.get(&url).await?;
    Ok(json!({ "url": url, "title": driver.title().await? }))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let scraper = Browser::scraper(scrape_heading_task).configure(|o| {
        o.parallel(2).block_images(true).max_retry(3).cache(true).headless(true)
    });
    let results = scraper.run(vec!["https://example.com/", "https://example.org/"]).await?;
    println!("{results}");
    scraper.close().await;
    Ok(())
}
```

**Macro form** (sugar over the same builders): `#[browser(parallel = 4, cache = true, block_images = true)] async fn …`
(`f()` returns the configured scraper, `f().run(data).await` runs it).

**Blocking facade** for simple scripts: `geocrawler::blocking` mirrors `Driver`, `Element` and the runners with sync methods.

Runnable examples (`cargo run -p geocrawler --example <name>`): `task`, `request`, `browser`, `sitemap`, `cloudflare`, `server`.

## Quick start (Python)

The bindings expose the Botasaurus API under the module name `geocrawler`; for the README-level API only the import line changes.

```bash
pip install maturin
maturin develop            # builds crates/gc-py and installs `geocrawler` into the active environment
```

```python
from geocrawler import browser, request, task, Driver, bt, cl, Cache

@browser(parallel=2, block_images=True, max_retry=3, cache=True)
def scrape_heading_task(driver: Driver, data):
    driver.get(data)
    return {"url": data, "title": driver.title}

scrape_heading_task(["https://example.com/", "https://example.org/"])
```

`run_async`, `async_queue`, `reuse_driver`, `DontCache`, the `Cache` API, `bt`, `cl`, `Request`/`Response` are available.
Unknown options raise `TypeError`; `cache_storage` and `create_driver` raise `NotImplementedError` (see [Known gaps](#known-gaps)).
Run the binding tests with `pytest crates/gc-py/tests` after `maturin develop`.

## Scraper options

Every option of the Python decorators exists; per-call overrides take the same names.

- **`@task`**: `parallel`, `data`, `metadata`, `cache` (`true` / `"REFRESH"`), `expires_in`, `cache_storage`, `beep`, `run_async`,
  `async_queue`, `close_on_crash`, `output`, `output_formats`, `raise_exception`, `must_raise_exceptions`, `max_retry`, `retry_wait`,
  `create_error_logs`.
- **`@request`**: the above plus `proxy`, `user_agent`.
- **`@browser`**: the above plus `block_images`, `block_images_and_css`, `window_size`, `tiny_profile`, `wait_for_complete_page_load`,
  `add_arguments`, `remove_default_browser_check_argument`, `chrome_executable_path`, `extensions`, `lang`, `headless`,
  `enable_xvfb_virtual_display`, `profile`, `reuse_driver`, `create_driver`, `host`, `port`.
- **New here**: `webrtc`, `geo_sync`, `cloudflare`, `human`, `human_mode`, `show_cursor`, per-item `timeout`, and
  `proxy = ProxySource::timeline(...)`.

Runner semantics follow Python exactly: a non-list input returns a single result; `parallel` runs at most *n* items at once and keeps
input order; list proxies cycle round-robin; a cache hit returns without launching a browser; a failed attempt closes the driver,
waits `retry_wait` and retries with a **fresh** driver; `NotFound` and `must_raise_exceptions` skip retries; a final failure writes
`error_logs/<timestamp>/{error.log,page.html,screenshot.png}` (newest 10 kept) and either raises or yields `null`.

## Driver, Cloudflare and human behaviour

- **Driver** – own thin CDP client (no `Runtime.enable`, no automation flags). Navigation, selectors with waits, iframes (including
  cross-site) and shadow roots (open and closed), text-matching finders, clicks, typing, uploads, drag and drop, scrolling,
  cookies/local storage, profiles, screenshots, downloads, request/response interception, in-page `fetch` (`driver.requests`),
  `google_get`, bot detection. Method names are the Python snake_case names.
- **Cloudflare** – `driver.get(url, bypass_cloudflare=true)` runs the full-page or Turnstile-widget flow with Python's timings and
  messages. Other modes: `FullPageOnly`, `WidgetOnly`, `WaitOnly`, `Manual` (prompt in the terminal), `AutoThenManual`.
  `driver.get_turnstile_token()` returns the solved token. `driver.export_clearance()` + `Request::with_clearance(...)` hands the
  `cf_clearance` cookie, user agent and proxy to the fast HTTP client, so one browser solve can unlock many plain requests (valid only
  while IP, UA and fingerprint stay the same).
- **Human mode** – Bézier mouse trajectories with Python's parameter tables, a cursor overlay, the `screenX/screenY` fix, and (new)
  real key-by-key typing with optional typos, wheel scrolling bursts, idle jitter, click hesitation and a seed for reproducible runs.
  `HumanProfile::parity()` (the default) behaves like Python.

## Stealth and proxies

- **WebRTC** – `WebRtcPolicy::ProxyOnly` is the default: `disable_non_proxied_udp` is written into the profile preferences and
  passed as a flag, so ICE candidates never reveal the real or LAN address. `Disabled` also removes the WebRTC APIs (opt-in, because a
  missing API is itself a fingerprint). Tested against a real proxy with a control run.
- **Geo-sync** – with a proxy, timezone, `Accept-Language` and geolocation follow the exit IP.
- **Hygiene** – `navigator.webdriver === false`, no `cdc_` globals, user-agent, client hints and TLS fingerprint describe the same
  browser. Overrides also reach cross-site iframes and workers (a `HeadlessChrome` leak inside the Turnstile iframe was found and
  fixed this way).
- **Local forwarding proxy** – authenticated upstreams (`http://user:pass@host:port`, `socks5://…`) are exposed to Chrome as a local
  unauthenticated proxy that can switch upstream without restarting Chrome.
- **Proxy Timeline** – `ProxyTimeline` (from `proxies.toml` or code) picks proxies by `round_robin | random | least_used | weighted |
  sticky_per_item`, rotates by time or request count, benches banned or failing proxies (`cooldown_on_ban`, `max_failures`),
  health-checks them, hands out a *different* proxy on a retry after a ban, and writes every decision to a JSONL log.
  `ProxyTimeline::report()` summarises, `ProxyTimeline::replay(path)` rebuilds state from a log.

```toml
[timeline]
strategy = "round_robin"
rotate_every = "5m"
cooldown_on_ban = "10m"
max_failures = 3
log = "output/proxy_timeline.jsonl"

[[proxy]]
url = "http://user:pass@1.2.3.4:8000"
weight = 2
country = "US"
```

## Requests, sitemaps and utilities

- **`Request`** – `get/post/put/patch/delete/head/options` with `params, data, json, headers, cookies, timeout, allow_redirects,
  verify, browser ("chrome" | "firefox"), os, referer`; headers are generated to match the emulated browser and OS. `Response` has
  `status_code, headers, cookies, text(), json(), content, url, ok, raise_for_status()`.
- **`Sitemap`** – robots.txt discovery, gz sitemaps, filters/extractors, parallel fetch with cache.
- **`cl`**, **`links`**, **`soupify`** (a `Soup` wrapper with `select`, `select_one`, `text`, `attr`), **`IPUtils`**, **`LocalStorage`**,
  **`Profiles`**, **`calc_max_parallel_browsers`**, **`env`** (`IS_PRODUCTION`, `IS_DOCKER`, …), `DontCache`, `NotFoundException`.
- **`bt`** – `write_json/csv/excel/html/file`, readers, temp variants, `zip_files`/`unzip_file`, `save_image`, S3 upload/download
  (feature `s3`). Files go to `output/` unless the name contains `/`.

## Cache and output files

- Cache path is `{cache_dir}/{fn_name}/{md5(json.dumps(data))}.json` with `py_json_dumps` producing the exact bytes of Python's
  `json.dumps` (separators, `ensure_ascii`, float repr, key order). A cache folder written by Python is read directly, and vice versa;
  golden tests enforce it. Corrupted entries are deleted on read.
- The full static `Cache` API is ported, plus a `CacheStorage` trait with file (default), SQLite (`sqlite` feature) and Postgres
  (`postgres` feature) backends.
- JSON and CSV outputs are byte-identical to Python's; Excel output is verified by reading both back.

## Server, UI and API

`gc-server` (re-exported as `geocrawler::server`) ports `botasaurus_server`: a scraper registry, a SQLite task queue, an executor
with per-type rate limits, "All Task" aggregation, result cache, filters/sorts/views, downloads (json/csv/excel) and the complete REST
API that the Botasaurus UI and the `botasaurus_api` Python client talk to.

```rust
use geocrawler::prelude::*;
use geocrawler::server::{Filter, ScraperSpec, Server, Sort};

let spec = ScraperSpec::from_task("headline", Task::named("headline", headline))
    .input_js("function getInput(controls) { controls.listOfTexts('queries', { isRequired: true }) }")
    .create_all_task(true)
    .split_task(|d| /* one task per query */ vec![])
    .filters(vec![Filter::min_number_input("rank")])
    .sorts(vec![Sort::numeric_descending("rank").default()]);
Server::new().add_scraper(spec)?.serve("127.0.0.1:8000").await?;
```

Task input is validated by the real `botasaurus-controls` npm package through Node (`npm i botasaurus-controls` in the data
directory). Without Node or the package the server prints a warning and accepts input as submitted. See `examples/server.rs`.

## Workspace layout

```
crates/
  gc-cdp/      CDP websocket client: connection, sessions, event bus
  gc-driver/   Chrome launcher, Driver, Tab, Element, iframes, human cursor, Cloudflare
  gc-stealth/  WebRTC policy, profile prefs, geo-sync, launch-flag hygiene
  gc-proxy/    local auth-forwarding proxy + Proxy Timeline
  gc-request/  TLS/HTTP2-impersonating client (the @request side), sitemap, IPUtils
  gc-core/     runners (task/request/browser), cache, output, retry, parallel
  gc-utils/    cl, links, soupify, bt file I/O, local storage, profiles
  gc-macros/   #[browser], #[request], #[task]
  gc-server/   task queue + REST API (botasaurus_server parity)
  gc-py/       PyO3 bindings and the Python package
  geocrawler/  umbrella crate users depend on
examples/      one runnable example per major feature
tests/fixtures/  golden files generated by the real Python implementation
reference/     (gitignored) the Python source, used as the spec
```

## Testing

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                                   # no network, no browser
cargo test --workspace --features e2e -- --ignored       # real Chrome, real sites, real proxy
pytest crates/gc-py/tests                                # after `maturin develop`
```

- Parity is tested against the real Python code: golden cache keys and output files, a casefy golden file, and for the server a
  78-step conversation recorded from the real Python `botasaurus_server` and replayed against `gc-server` (plus the real
  `botasaurus_api` client).
- The e2e tests use a real Chrome, real Cloudflare demo pages and, for proxy and WebRTC tests, a proxy given in the
  `GC_TEST_PROXY` environment variable (never stored in the repo). Each has a control run, so a leak or a failure would show.
- Browser tests never run in plain `cargo test`.

## Performance: Python vs Rust

Measured on one machine (8 logical CPUs, Linux 6.8), Rust in the release profile (criterion medians), Python 3.10.12, back to
back with no other load. The request rows hit the **same** local server for both. Reproduce with `cargo bench -p geocrawler --bench core`
and `python3 benchmarks/py_bench.py <port>`; the method and every caveat are in [BENCHMARKS.md](BENCHMARKS.md).

| Benchmark | Rust | Python | Result |
|---|---:|---:|---|
| HTML parse + select, 500 items (~60 KB) | 2.16 ms | 97.4 ms | **Rust 45× faster** |
| 1000 GETs, 50 in flight | 27.1 ms (36.9 K req/s) | 876 ms (1.1 K req/s) | **Rust 32× faster** |
| 1 sequential GET (2 KB, keep-alive) | 90 µs | 639 µs | Rust 7× faster |
| `cl.extract_emails` | 0.28 µs | 4.77 µs | Rust 17× faster |
| `cl.extract_numbers` | 0.90 µs | 6.77 µs | Rust 7.5× faster |
| `cl.snakecase` | 3.02 µs | 20.2 µs | Rust 6.7× faster |
| `cl.extract_links` | 0.42 µs | 2.74 µs | Rust 6.5× faster |
| cache `has` × 1000, parallel (half hit) | 4.33 ms | 32.9 ms (16 threads) | Rust 7.6× faster |
| cache key (`json.dumps` + md5) | 1.72 µs | 4.18 µs | Rust 2.4× faster |
| cache `has` (single miss) | 3.0 µs | 4.0 µs | Rust 1.3× faster |
| cache `get` (single hit, one file) | 58 µs | 46.7 µs | **Python 1.2× faster** |
| cache `put` (single small entry) | 87 µs | 56.2 µs | **Python 1.5× faster** |

![Python vs Rust: time as the workload grows](docs/benchmarks.png)

_Time (lower is better) as the workload grows, measured on the same machine against the same local server; the lines are medians of 5-7 runs.
Reproduce: see the header of `benchmarks/make_chart.py`. Raw data: `benchmarks/results/`._

Fetching pages (50 in flight, Rust `Request` vs Python `requests` with 50 threads):

| requests | Rust | Python | Rust faster by |
|---:|---:|---:|---:|
| 100 | 5.7 ms | 85.6 ms | 15x |
| 500 | 14.5 ms | 405.2 ms | 28x |
| 1000 | 26.0 ms | 1094.8 ms | 42x |
| 2000 | 51.0 ms | 1819.4 ms | 36x |
| 5000 | 122.2 ms | 6181.6 ms | 51x |

Parsing and selecting HTML (Rust `soupify` vs `beautifulsoup4` with `html.parser`):

| items | Rust | Python | Rust faster by |
|---:|---:|---:|---:|
| 100 | 0.4 ms | 16.8 ms | 38x |
| 250 | 1.0 ms | 43.3 ms | 42x |
| 500 | 2.2 ms | 88.5 ms | 40x |
| 1000 | 4.6 ms | 176.3 ms | 38x |
| 2000 | 9.1 ms | 370.5 ms | 41x |

Parsing stays about 40x faster at every size. The request gap widens with load (15x at 100 requests, 51x at 5000) because Python's
thread pool saturates while Rust stays flat; these runs gave 42x at 1000 requests where the table above says 32x (different harness
and run, same order of magnitude; numbers vary about ±10 % and more for the threaded Python side). The single-operation table
above shows the full picture, including the two cache operations where Python is faster.

How to read it:

- **Rust wins on CPU work and concurrency.** Parsing, cleaning and HTTP client overhead are much cheaper, and thousands of requests can
  be in flight on a few threads because there is no GIL.
- **Python wins on single cache reads and writes.** Our `put` writes a temp file and renames it, so Ctrl-C can never leave a
  half-written entry (Python writes in place), and `get` keeps key order so cache keys and output stay byte-identical to Python's.
  Entries up to 32 KB are handled inline; larger ones and batches use `tokio::fs`.
- **Browser work is not faster.** Rust does not make Chrome render pages faster, so browser scrapers are bound by Chrome and the
  network. The gains there come from orchestration (parallel runners without the GIL, cache lookups that skip launching Chrome) and
  from the stealth and proxy additions, not from raw page speed. No browser benchmark is claimed.
- **Caveats on the comparison:** the Python cache column re-implements the same operations with plain `json`/`os` (it is not
  Botasaurus' `Cache` class); parsing uses `beautifulsoup4` with `html.parser` (with `lxml` Python would be faster, but still slower
  than html5ever); the request rows use Python `requests`, not `botasaurus_requests` (which needs a Go library not available on the
  test machine); requests run over loopback, so they show client overhead, not internet latency. Numbers vary about ±10 % between runs.
- Memory use has **not** been measured, so no claim is made about it.

## Known gaps

Full list in [PROGRESS.md](PROGRESS.md). The main ones:

- The Botasaurus UI frontend (Next.js) is not built or run here; only the API it calls is verified.
- Server: SQLite only (no Postgres/MySQL `database_url`), no Kubernetes master/worker executors, no `DontCache` handling, Rust
  scrapers only (no registering Python functions).
- Python bindings: `cache_storage` and `create_driver` are not supported; 117 of the 130 public `driver.py` names are exposed.
- No PerimeterX solver (detection only, as upstream).
- S3 and Postgres cache storage compile and pass clippy but were not tested against live services.
- Browser results depend on the Chrome version and on the sites you test; Cloudflare changes its challenge often.

## License

MIT. This is a general-purpose scraping framework like upstream; use it within the law and the terms of the sites you access.
