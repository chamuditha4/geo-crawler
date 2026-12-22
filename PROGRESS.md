# Progress

Phases follow CLAUDE.md §9. One phase at a time.

## Phase 1 — scaffold, cache, bt output, `@task` runner — DONE (with the gaps listed below)

Gates run on the final tree: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace` — all pass. No browser code yet, so e2e is not applicable.

Implemented
- Workspace: `gc-utils`, `gc-core`, `geocrawler` (umbrella). Other crates from §1 are created in the phase that needs them
  (no empty placeholder crates).
- `py_json_dumps` / `py_json_dumps_indent` / `py_float_repr`: byte-identical to `json.dumps`
  (golden: `tests/fixtures/cache_keys.json`, 50 cases incl. surrogate pairs, `1e+16`, DEL escaping).
- `Cache` full static API, `CacheStorage` trait, `FileCacheStorage`, `DontCache`, `CacheMode`; reads a cache folder written by Python
  (`tests/fixtures/cache_py`).
- `bt`: json / csv / xlsx / html / file / temp writers+readers, output directory handling. JSON and CSV are byte-identical to Python;
  xlsx is checked by reading both back.
- `@task` runner: `Task` builder with every `@task` option, per-call overrides (`run_with`), parallel (bounded `Semaphore`+`JoinSet`,
  input order kept, at most N tasks alive), retry / `retry_wait`, `NotFound` + `must_raise_exceptions` branches, cache / REFRESH /
  DontCache / `expires_in`, `run_async` -> `AsyncResult`, `async_queue` (dedup, put-after-get error), output formats, `print_running`,
  error logs without a driver (newest 10 kept).
- Generators for fixtures: `tests/fixtures/gen/gen_fixtures.py` (Python 3.10.12, run against the `reference/` clone).

Phase 1 leftovers, finished in the Phase 2 session
- `bt::zip_files` / `bt::unzip_file` — tested, Python's `zipfile` reads our archive. Zip-slip entries are rejected.
- `s3` feature (`bt` S3 module: `upload_to_s3`, `download_from_s3`) — compiles and passes clippy; **not tested against a real bucket**.
- `SqliteCacheStorage` (`sqlite` feature) — tested; key is `sha256(json.dumps([fn, key]))` and the table layout matches Python.
- `PostgresCacheStorage` (`postgres` feature) — compiles and passes clippy; **not tested against a live server**. Plaintext (`NoTls`) connections only.

Still open from Phase 1
- `bt::save_image` — needs the Phase 5 HTTP client.
- `blocking` facade and `#[task]` proc-macro (Phase 7).

## Phase 2 — gc-cdp + Chrome launch + core Driver — DONE (subset of §4.2; rest is Phase 6a)

Gates on the final tree: fmt, clippy (default and `--all-features`), `cargo test --workspace`, and
`cargo test --workspace --features e2e -- --ignored` (9 browser tests against Chrome 132, all pass; no Chrome
process and no `/tmp/bota` folder left afterwards).

Implemented
- `gc-cdp`: own websocket client (id correlation, per-domain event bus, 200 s command timeout). It never enables a CDP domain by itself.
- `gc-driver`:
  - `DriverConfig` -> `ResolvedConfig`: Python's default Chrome flags verbatim (unit-tested), dedupe, `--headless=new`, `--no-sandbox` (root/Docker),
    `lang`, `extensions`, plain `proxy`, `window_size` (incl. `RANDOM`/`HASHED` with Python's `myHash`), explicit `user_agent`,
    persistent `profile`, `tiny_profile`, Python's validation errors. Never `--enable-automation` / `--remote-debugging-pipe`.
  - Launcher: free port 50000-55000, own process group, 3 startup attempts, Xvfb (falls back to headless with Python's message),
    graceful `Browser.close` -> SIGTERM -> SIGKILL on the whole group, temp-profile deletion, dead-profile cleanup, `Drop` fallback,
    Ctrl-C / SIGTERM closes every Chrome and exits 130 (`disable_signal_handler()` opts out).
  - `Driver`: `get`/`get_with`, `get_via`, `open_link_in_new_tab`, `reload`, `switch_to_tab`, `tabs`, `run_on_new_document`, `run_cdp_command`,
    `run_js`, `current_url`, `title`, `page_html`, `page_text`, `user_agent`, `select`/`select_all`/`count`/`is_element_present`/`wait_for_element`,
    `click`, `type_text`, `get_text`, `get_attribute`, `remove`, cookies (`get/add/delete`, dict form), `save_screenshot`,
    `sleep`/`short_random_sleep`/`long_random_sleep`, `block_urls`/`block_images`/`block_images_and_css`, `grant_all_permissions`,
    `allow_insecure_connections`, `close`. `Wait::{SHORT,LONG,VERY_LONG}`. Retry flags on `driver.config().retry`.
  - `Element`: `text`, `html`, `tag_name`, `get_attribute`, `value`, `src`, `href`, `run_js`, `click`, `focus`, `type_text`, `remove`.
  - All `Error` variants named in §4.2 exist with Python's messages.
- Stealth in this phase: no `Runtime.enable`; no red "flash" dot injected into the page on click; `navigator.webdriver === false`, no `cdc_`
  globals and no `Headless` in the UA are asserted by an e2e test.
- Memory: selectors use `DOM.getDocument{depth:0}` + `querySelector` (Python dumps the whole DOM tree on every query); elements are a
  `backendNodeId` plus an attribute snapshot, and remote objects are released after each call.

Not done in Phase 2 (tracked; none of these pretends to work)
- `bypass_cloudflare=true` returns `Error::Unimplemented` (Phase 6c).
- Credentialed proxies return `Error::Unimplemented` (Phase 4 forwarder). Unauthenticated `--proxy-server` works.
- WebRTC policy and geo-sync (Phase 4). **Until then a proxied browser can still leak the real IP through WebRTC.**
- `UserAgent::Random` / `Hashed` return `Error::Unimplemented`: Python's list is Chrome 115-120 strings, which would not match the real browser
  and would contradict §5.3. To be redone together with client hints / the TLS profile.
- `Network.setUserAgentOverride` in headless strips `Headless` from the UA string only; `userAgentData` brands are not patched yet (Phase 4/5).
- Everything else in the driver.py list: iframes, shadow roots, text-matching selectors, `driver.requests`, interception, downloads,
  `google_get`, `profile` get/set, local storage, element screenshots, `get_all_links`/images, `type_by_label`, checkboxes, `select_option`,
  uploads, scrolling, mouse methods (Phase 6a/6b).
- Tabs opened by the page itself (`window.open`) are not tracked automatically; use `driver.tabs()`.
- The `#[browser]` runner, `reuse_driver` pool and driver-based error logs (Phase 3).

## Phase 3 — `@browser` runner — NOT STARTED
## Phase 4 — gc-proxy: local forwarder, Proxy Timeline, WebRTC policy, geo-sync — NOT STARTED
## Phase 5 — gc-request (wreq), `@request`, cl, links, sitemap, soupify, IPUtils — NOT STARTED
## Phase 6a/6b/6c — rest of Driver API, human behaviour, bot detection + Cloudflare — NOT STARTED
## Phase 7 — macros, blocking facade, benchmarks — NOT STARTED
## Phase 8 — PyO3 bindings — NOT STARTED
## Phase 9 — server/UI/API — only after the user confirms
