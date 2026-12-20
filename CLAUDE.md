# geo-crawler — Botasaurus, rewritten in Rust

This repo is a Rust port of the Python scraping framework **Botasaurus**
(https://github.com/omkarcloud/botasaurus). It must keep **every public feature** of Botasaurus.
On top of that it adds:

1. **Speed**: async Rust orchestration, no GIL, no Node.js sidecar, and fast parsing and caching.
2. **Stealth hardening**: WebRTC IP-leak blocking, no JS-patch fingerprints, and timezone/locale
   that match the proxy.
3. **Proxy Timeline**: proxy scheduling, rotation and health tracking over time, plus a log of
   every proxy decision that you can replay (see §6).

The workflow is to implement one phase at a time (§9) and keep `PROGRESS.md` up to date.

---

## 0. Ground rules (read first)

- **Read the reference source before you implement anything.** The Python code is the spec. Clone
  it into `reference/`. This folder is gitignored. Never commit it, and never edit it.
  ```bash
  mkdir -p reference && cd reference
  for r in botasaurus botasaurus-driver botasaurus-requests botasaurus-proxy-authentication; do
    git clone --depth 1 https://github.com/omkarcloud/$r.git
  done
  ```
  Key files:
  | Area | Python file |
  |---|---|
  | `@browser` decorator | `reference/botasaurus/botasaurus/browser_decorator.py` |
  | `@request` decorator | `reference/botasaurus/botasaurus/request_decorator.py` |
  | `@task` decorator | `reference/botasaurus/botasaurus/task_decorator.py` |
  | parallel / async queue / error logs / output | `reference/botasaurus/botasaurus/decorators_common.py` |
  | cache | `reference/botasaurus/botasaurus/cache.py`, `cache_storage.py`, `dontcache.py` |
  | output files (json/csv/xlsx/zip/s3) | `reference/botasaurus/botasaurus/output.py`, `bt.py` |
  | data cleaners | `reference/botasaurus/botasaurus/cl.py` |
  | links / sitemap | `reference/botasaurus/botasaurus/links.py`, `sitemap.py`, `sitemap_parser_utils.py` |
  | misc utils | `ip_utils.py`, `local_storage.py`, `profiles.py`, `calc_max_parallel_browsers.py`, `env.py`, `soupify.py`, `user_agent.py`, `window_size.py`, `lang.py` |
  | Driver API (≈200 methods) | `reference/botasaurus-driver/botasaurus_driver/driver.py` |
  | Chrome launch + flags | `reference/botasaurus-driver/botasaurus_driver/core/config.py`, `core/browser.py` |
  | CDP tab/element internals | `reference/botasaurus-driver/botasaurus_driver/core/tab.py`, `core/element.py`, `core/connection.py` |
  | Cloudflare bypass | `reference/botasaurus-driver/botasaurus_driver/solve_cloudflare_captcha.py` |
  | bot detection naming | `reference/botasaurus-driver/botasaurus_driver/opponent.py` |
  | in-page fetch (`driver.requests`) | `reference/botasaurus-driver/botasaurus_driver/requests.py` |
  | tiny profile / cookies | `reference/botasaurus-driver/botasaurus_driver/tiny_profile.py`, `profile.py` |
  | human mouse | `reference/botasaurus/botasaurus_humancursor/src/botasaurus_humancursor/*.py` |
  | TLS-impersonating HTTP | `reference/botasaurus-requests/botasaurus_requests/*.py` |
  | authenticated proxy | `reference/botasaurus-proxy-authentication/botasaurus_proxy_authentication/__init__.py` |
  | server / UI / API (late phase) | `reference/botasaurus/botasaurus_server/`, `botasaurus_api/` |
  | detection test script | `reference/botasaurus/bot_detection_tests.py` |
- **Parity first, then improve.** Match Python's behaviour (defaults, retry semantics, file
  layout, cache keys) unless this file says otherwise. If you diverge on purpose, add a row to
  `PARITY.md` with the reason.
- **No silent stubs.** If you cannot finish a feature, use `todo!("<what is missing>")` or return a
  typed `Error::Unimplemented`, and record it in `PROGRESS.md`. Never fake a success.
- **Before you say a phase is done**, all of these must pass:
  `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
  If the phase touches the browser, also run the e2e tests: `cargo test --workspace --features e2e -- --ignored`.
- Ask the user before you add a dependency that needs a system library beyond Chrome, a C
  toolchain and BoringSSL's build needs (cmake, clang).
- Do not commit unless the user asks.

---

## 1. Workspace layout

```
geo-crawler/
├── Cargo.toml                 # [workspace]
├── CLAUDE.md  PROGRESS.md  PARITY.md
├── crates/
│   ├── gc-cdp/                # CDP websocket client: connection, sessions, event bus
│   ├── gc-driver/             # Chrome launcher, Driver, Tab, Element, IFrame, human cursor, Cloudflare
│   ├── gc-stealth/            # WebRTC policy, profile prefs, geo-sync, launch-flag hygiene
│   ├── gc-proxy/              # local auth-forwarding proxy + Proxy Timeline
│   ├── gc-request/            # TLS/HTTP2-impersonating client (the @request side)
│   ├── gc-core/               # decorators-as-builders: browser/request/task runners, cache, output, retry, parallel
│   ├── gc-utils/              # cl, links, sitemap, soupify, bt file I/O, ip utils, local storage, profiles
│   ├── gc-macros/             # #[browser], #[request], #[task] proc-macro sugar over gc-core
│   ├── geocrawler/            # umbrella crate that re-exports everything (users depend on this)
│   └── gc-py/                 # (Phase 8) PyO3 bindings: Python API with the same names as botasaurus
├── examples/                  # one runnable example per major feature
├── tests/fixtures/            # Python-generated golden files (cache hashes, csv/xlsx output, etc.)
└── reference/                 # gitignored Python source
```

Users should only need `use geocrawler::prelude::*;`.

## 2. Tech choices (decided, don't re-litigate)

| Concern | Choice | Notes |
|---|---|---|
| Async runtime | `tokio` (multi-thread) | Everything is async inside. Offer a `blocking` facade for gc-py and simple scripts. |
| CDP transport | `tokio-tungstenite` + own client | Write our own thin client, like botasaurus-driver does (it's a nodriver fork). Do **not** use chromiumoxide's high-level browser: it calls `Runtime.enable` and similar domains eagerly, and that is detectable. You **may** use the `chromiumoxide_cdp` crate for generated protocol types only. If it fights you, write a small codegen from `browser_protocol.json`. |
| HTTP impersonation | `wreq` (formerly `rquest`) with `wreq-util` emulation | BoringSSL with Chrome/Firefox JA3/JA4 + HTTP/2 fingerprints. Replaces the Go tls-client `.so` that botasaurus-requests loads. |
| Header generation | port `botasaurus_requests/headers.py` | Headers must match the browser, OS and version being emulated. |
| HTML parsing (`soupify`) | `scraper` (html5ever) | Offer a `Soup` wrapper with `select`, `select_one`, `text`, `attr`. |
| JSON | `serde_json` with the **`preserve_order`** feature | Needed for Python-compatible cache keys (§5.3). |
| CSV / Excel | `csv`, `rust_xlsxwriter` (write), `calamine` (read) | |
| Zip | `zip` | |
| S3 | `aws-sdk-s3` behind the `s3` feature | |
| Hashing | `md-5` | Cache keys are md5. |
| Errors | `thiserror` in libraries, `anyhow` only in examples | One `geocrawler::Error` enum, re-exported. |
| Logging | `tracing` | Keep Python's user-facing `print`s ("Running", "Written", file lists) as plain stdout. |
| Local proxy | `tokio` + `hyper` 1.x | Replaces Node `proxy-chain`. |
| Python bindings | `pyo3` + `maturin` | Phase 8. |

MSRV: latest stable. Edition 2021 (or 2024 if every dependency supports it).

---

## 3. Core API: decorators become builders (gc-core)

Python decorators take ~35 options, and the caller can override each one per call through
`**kwargs`. In Rust, model this as **one options struct per scraper type plus a runner**. Add
the proc-macro attribute as sugar on top.

```rust
use geocrawler::prelude::*;

// builder form (primary)
let scraper = Browser::scraper(scrape_heading)
    .parallel(4)
    .cache(true)
    .block_images(true)
    .proxy(ProxySource::timeline("proxies.toml"))
    .max_retry(3)
    .output_formats([Format::Json, Format::Csv]);
let results: Vec<Value> = scraper.run(vec!["https://a.com", "https://b.com"]).await?;

async fn scrape_heading(driver: &Driver, data: String) -> Result<Value> {
    driver.get(&data).await?;
    Ok(json!({ "heading": driver.get_text("h1").await? }))
}

// macro form (sugar, Phase 7)
#[browser(parallel = 4, cache = true, block_images = true)]
async fn scrape_heading(driver: &Driver, data: String) -> Result<Value> { ... }
```

### 3.1 Option parity: every option must exist

**`@browser`** (check against `browser_decorator.py`): `parallel` (int **or** fn → int), `data`
(value **or** fn), `metadata`, `cache` (`bool | "REFRESH"`), `expires_in`, `cache_storage`,
`block_images`, `block_images_and_css`, `window_size`, `tiny_profile`,
`wait_for_complete_page_load`, `add_arguments` (list **or** fn(data) → list),
`remove_default_browser_check_argument`, `chrome_executable_path`, `extensions`, `lang`,
`headless`, `enable_xvfb_virtual_display`, `beep`, `close_on_crash`, `async_queue`, `run_async`,
`profile`, `proxy` (str | list | fn(data)), `user_agent`, `reuse_driver`, `output` (`"default"` |
filename | fn | None), `output_formats`, `raise_exception`, `must_raise_exceptions`, `max_retry`,
`retry_wait`, `create_error_logs`, `create_driver`, `host`, `port`.

Every option marked "fn(data)" in Python must accept either a value or a closure over the input
item. Use one generic `Dyn<T>` enum: `Dyn::Value(T) | Dyn::Fn(Arc<dyn Fn(&Value) -> T + Send + Sync>)`.

**`@request`**: `parallel, data, metadata, cache, expires_in, cache_storage, beep, run_async,
async_queue, proxy, user_agent, close_on_crash, output, output_formats, raise_exception,
must_raise_exceptions, max_retry, retry_wait, create_error_logs` (`use_stealth` is deprecated:
accept it and print the same warning).

**`@task`**: the same as `@request` minus `proxy` and `user_agent`.

New options (ours, not in Python): `webrtc: WebRtcPolicy` (§5.1), `geo_sync: bool` (§5.2),
`proxy: ProxySource::Timeline(..)` (§6), `timeout` for each item, `cloudflare: CloudflareMode`
(§4.3.3), `human: HumanProfile` and `human_mode: bool` (start with human mode on) (§4.4.5),
`show_cursor: bool` (§4.4.4).

### 3.2 Runner semantics (copy them exactly)

Follow `wrapper_browser` / `run_task` in `browser_decorator.py`:
- If input data is not a list → wrap it, run, and return the single result (`return_first`).
- `parallel`: `n = min(len(data), parallel)`. If n ≤ 1, run sequentially. Otherwise run up to n
  items at once with a **tokio `Semaphore` + `JoinSet`, keeping results in input order** (Python
  uses joblib threads). When `parallel` is a fn, print `Running {n} Browsers in Parallel`.
- A list `proxy` cycles round-robin within one call (`itertools.cycle`). `evaluate_proxy` on a
  list picks at random.
- Cache: if `cache == true` and there is a hit (respecting `expires_in`), return it **without
  launching a browser**. On success, write the result when `cache` is `true` or `"REFRESH"`. A
  `DontCache(result)` return value deletes the entry, and the caller gets the inner value.
- Retry: on error, if `max_retry > attempt`, close the driver, sleep `retry_wait`, and retry with
  a **fresh** driver. Set `driver.config.is_retry`, `retry_attempt` and `is_last_retry`.
- `NotFoundException` (`raise_maximum_1_time`) and `must_raise_exceptions` skip retries. Copy the
  exact branches.
- On final failure: print the traceback and `Task failed for input: …`. Write error logs
  (§3.4). If `!close_on_crash && !IS_PRODUCTION`, open DevTools when headless and pause with
  `driver.prompt("We've paused the browser to help you debug. Press 'Enter' to close.")`. Then
  close the driver, and raise if `raise_exception`, otherwise return `None`/`null` for that item.
- `reuse_driver`: keep a driver pool on the scraper. `scraper.close()` drains it. Ctrl-C must
  close every pooled Chrome.
- `run_async`: return a handle with `.get()` and `.is_completed()` (`AsyncResult`).
- `async_queue`: return a queue with `.put(items)` (deduped by value, same as `get_unique`) and
  `.get()` (finish, join, flatten). `put` after `get` is an error.
- `metadata`: if it is set, the user fn receives `(driver, data, metadata)`. In Rust, provide a
  second constructor `scraper_with_metadata`.
- Output (`write_output`): skip when `output` is `None`. Call the fn when `output` is a fn.
  Otherwise write `output/<fn_name or output>.{json,csv,xlsx}` for each format, then print
  `Written` and the file list. Skip it in async_queue mode.
- Print `Running` once per process (`print_running`).

### 3.3 Cache (must stay compatible with Python cache folders)

- Path: `{cache_dir}/{fn_name}/{md5(py_json_dumps(data))}.json`. Default `cache_dir` is
  `cache/`. Users can change it with `Cache::set_cache_directory`.
- **`py_json_dumps` must be byte-identical to Python `json.dumps(data)`.** That means `", "` and
  `": "` separators, `ensure_ascii=True` (non-ASCII → `\uXXXX`, astral chars as surrogate pairs),
  insertion key order, and Python float repr (`1e+16`, `1.0`, `inf` → `Infinity`). Write golden
  tests: generate fixtures with Python into `tests/fixtures/cache_keys.json` and assert equality.
- Delete corrupted JSON files on read and treat them as a miss.
- Port the whole `Cache` static API: `put, get, has, hash, get_item_by_hash, get_items,
  get_random_items, get_items_hashes, is_item_older_than, delete, delete_items,
  delete_items_by_hashes, delete_items_by_filter, filter_items_in_cache,
  filter_items_not_in_cache, clear, get_cached_items_count, print_cached_items_count,
  delete_corrupted_items`.
- `CacheStorage` trait (`get/put/delete`) with `FileCacheStorage` as the default. Add SQLite and
  Postgres behind features (`reference/botasaurus/sqlite-cache-storage`, `pg-cache-storage`).
- Speed: cache reads and writes go through `tokio::fs` or `spawn_blocking`. For big batches, check
  existence in parallel.

### 3.4 Error logs
`error_logs/<YYYY-mm-dd_HH-MM-SS>/{error.log, page.html, screenshot.png}`. Keep the newest 10
folders and delete the rest (`clean_error_logs`).

---

## 4. Driver (gc-cdp + gc-driver)

### 4.1 Launch (`core/config.py`, `core/browser.py`)
- Find Chrome (or use `chrome_executable_path`). Pick a free port, or `host`/`port` when given.
- Default args must equal Python's list exactly (`--start-maximized`, `--remote-allow-origins=*`,
  `--no-first-run`, `--no-service-autorun`, `--no-default-browser-check` unless removed,
  `--homepage=about:blank`, `--no-pings`, `--password-store=basic`, `--disable-infobars`,
  `--disable-breakpad`, `--disable-dev-shm-usage`, `--disable-session-crashed-bubble`,
  `--disable-features=IsolateOrigins,site-per-process`, `--disable-search-engine-choice-screen`,
  …). Read the file for the full list. **Never** add `--enable-automation` or
  `--remote-debugging-pipe` defaults that leak automation.
- `headless` → `--headless=new`. Add `--no-sandbox` when root or in Docker. `lang` → `--lang=` and
  the Accept-Language override. `user_agent` and `window_size` (named presets in `window_size.py`
  / `user_agent.py`, e.g. `REAL`, `RANDOM`, `HASHED`). `extensions` → `--load-extension`.
  `enable_xvfb_virtual_display` (Linux, via the `Xvfb` binary). `profile` → a persistent
  user-data-dir under `profiles/`. `tiny_profile` → a temp dir plus cookies saved to and loaded
  from JSON.
- Retry Chrome startup the way `create_chrome_with_retries` does. Kill the whole process tree on
  close, and on drop as a fallback.

### 4.2 Driver / Tab / Element / IFrame / ShadowRoot API
Port **every public method** listed in `driver.py`. Run
`grep -n "    def [a-z]" reference/botasaurus-driver/botasaurus_driver/driver.py` to get the list.
Groups:
- Navigation: `get(link, bypass_cloudflare, js_to_run_before_new_document, wait, timeout)`,
  `open_link_in_new_tab`, `get_via(link, referer)`, `google_get`, `get_via_this_page`, `reload`,
  `is_in_page`, `wait_for_page_to_be`, `switch_to_tab`, `current_url`, `title`, `page_html`,
  `page_text`.
- Selection: `select`, `select_all`, `count`, `select_iframe`, `get_iframe_by_link`,
  `get_element_containing_text`, `get_all_elements_containing_text`,
  `get_element_with_exact_text`, `get_all_elements_with_exact_text`, `get_element_at_point`,
  `wait_for_element`, `is_element_present`, `get_shadow_root`.
- Interaction: `click`, `click_at_point`, `click_element_containing_text`, `type`,
  `type_by_label`, `clear`, `focus`, `set_value`, `set_text`,
  `check_element[_by_label]`, `uncheck_element[_by_label]`, `select_option`, `get_input_by_label`,
  `upload_file`, `upload_multiple_files`, `drag_and_drop[_to]`, `mouse_press`, `mouse_release`,
  `mouse_press_and_hold`, `move_mouse_to_point`, `move_mouse_to_element`, `move_mouse_here`,
  `scroll`, `scroll_to_bottom`, `can_scroll_further`, `scroll_into_view`, `remove`.
- Extraction: `get_text`, `get_attribute`, `get_all_attributes`, `get_link`, `get_all_links`,
  `get_image_link`, `get_all_image_links`, `get_js_variable`, element `text/html/tag_name/parent/
  children/all_parents/src/href/value/get_bounding_rect/get_parent_which_is/
  get_parent_which_satisfies`.
- JS & CDP: `run_js(script, args)`, `run_on_new_document`, `run_cdp_command`,
  `prevent_fetch_spying`, `before_request_sent(handler)`, `after_response_received(handler)`,
  `collect_response(s)`, `driver.requests.get/post` (fetch inside the page, parallel-capable,
  `requests.py`).
- Storage: `get_cookies[_dict]`, `add_cookies`, `delete_cookies`, `get/add/delete_local_storage`,
  `get/add/delete_cookies_and_local_storage`, `local_storage` accessor, `profile` get/set
  (`profile.py`).
- Media / files: `save_screenshot`, `save_element_screenshot`, `download_file`,
  `download_element_video`, `is_element_video_downloaded`.
- Bot handling: `get_bot_detected_by`, `is_bot_detected`, `is_bot_detected_by_cloudflare`,
  `detect_and_bypass_cloudflare`, `prompt_to_solve_captcha`, `prompt`, `beep`.
- Human mode: `enable_human_mode`, `disable_human_mode`, `is_human_mode_enabled`. The full spec
  is in §4.4.
- Misc: `sleep`, `short_random_sleep`, `long_random_sleep`, `sleep_forever`, `block_urls`,
  `block_images`, `block_images_and_css`, `grant_all_permissions`, `allow_insecure_connections`,
  `open_in_devtools`, `close`.
- `Wait` consts: `SHORT=4`, `LONG=8`, `VERY_LONG=16` (seconds). Default element wait is `SHORT`.
  The `wait` parameter in selectors means poll until found or timeout.
- Errors (`exceptions.py`): map each one to an `Error` variant with the same name:
  `DriverException`, `UnavailableMethodError`, `GoogleCookieConsentException`,
  `IframeNotFoundException`, `NoProfileException`, `InvalidProfileException`,
  `ElementWithTextNotFoundException`, `ElementWithSelectorNotFoundException`,
  `InputElementForLabelNotFoundException`, `CheckboxElementForLabelNotFoundException`,
  `PageNotFoundException`, `CloudflareDetectionException`, `ElementInitializationException`,
  `NoSuchElementExistsException`, `ShadowRootClosedException`, `DetachedElementException`,
  `ElementPositionNotFoundException`, `ElementPositionException`,
  `ElementScreenshotException`, `ScreenshotException`, `InvalidFilenameException`,
  `ChromeException`, `JavascriptException`, `JavascriptSyntaxException`,
  `JavascriptRuntimeException`. `must_raise_exceptions` matches on these variants.
- `google_get(accept_google_cookies=true)`: open google.com once per driver. If the URL contains
  `/sorry/`, print `Blocked by Google`. Otherwise click `button#L2AGLb` if it is there and verify
  the consent cookie (`perform_accept_google_cookies_action`). Then call `get_via(link,
  "https://www.google.com/")`.

The Rust method names stay **snake_case identical** to Python. Methods are `async`. The `blocking`
facade mirrors them one to one.

### 4.3 Bot detection and Cloudflare bypass (full spec)

Source: `solve_cloudflare_captcha.py`, `opponent.py`, `Driver.get_bot_detected_by` in
`driver.py`, and `driver_utils.py`. Put it in `crates/gc-driver/src/cloudflare/` with one file
per stage: `detect.rs`, `full_page.rs`, `widget.rs`, `wait.rs`, `mod.rs`.

#### 4.3.1 Detection (`Opponent`)
`enum Opponent { Cloudflare, PerimeterX }`. Keep the display strings `"Cloudflare"` and
`"PerimeterX"`.
`get_bot_detected_by()` checks these in order:
1. `title == "Just a moment..."` → `Cloudflare` (full-page challenge).
2. `select('[name="cf-turnstile-response"]:not(#cf-invisible-turnstile [name="cf-turnstile-response"])', wait=None)`
   exists → `Cloudflare` (visible Turnstile widget). Note the `:not(...)`: invisible Turnstile is
   **not** a detection.
3. An element containing the text `"Please verify you are a human"` → `PerimeterX` (detected
   only; Python has no solver).
4. Otherwise `None`.

`is_bot_detected()` returns `opponent.is_some()`. `is_bot_detected_by_cloudflare()` returns
`opponent == Cloudflare`.

#### 4.3.2 Python's solver (port exactly; this is mode `Auto`)
`bypass_if_detected(driver)`: if the opponent is Cloudflare, call `solve_full_cf` when the title
is `"Just a moment..."`, otherwise `solve_widget_cf`.

Helpers:
- `get_rayid`: text of `.ray-id code`.
- `get_turnstile_parent`: the parent of the Turnstile response input (the selector above).
- `get_iframe_content`: parent → `get_shadow_root()` (iframe tab) → `get_shadow_root()` again
  (the content inside the iframe).
- `get_widget_iframe`: the same chain. On `ShadowRootClosedException`, fall back to
  `get_iframe_by_link("challenges.cloudflare.com", wait=8)`, then patch that iframe's rect so it
  returns the Turnstile parent's rect with the iframe offset. Re-raise if the fallback also finds
  nothing. Any other error → `None`.
- `get_checkbox(iframe)`: `iframe.select("input", wait=None)`.
- `is_taking_long(iframe)`: the iframe text contains `"is taking longer than expected"`.
- `issuccess` / `isfailure`: `#success` / `#fail` with
  `style="display: grid; visibility: visible;"`.
- `wait_till_document_is_ready(tab, wait_for_complete_page_load, timeout=60)`: poll every 0.1 s for
  `readyState === 'complete'`, or for `interactive || complete` when
  `wait_for_complete_page_load` is false. Raise a timeout error after `timeout`.

**Full-page flow (`solve_full_cf`)**:
1. Poll every 0.75 s until the iframe content appears. If Cloudflare is no longer detected, wait
   for the document and return.
2. Save `previous_ray_id`. Loop with a **16 s** budget: re-find the iframe (same 0.75 s polling
   and early exit). If there is a checkbox, do a **hidden-cursor human click** (move with
   `is_jump=true`, then `click(skip_move=true)`), then `wait_till_cloudflare_leaves`, then wait
   for the document and return. Sleep 1 s between checks. When the budget runs out, print
   `Cloudflare has not given us a captcha. Exiting ...` and raise `CloudflareDetectionException`.

**`wait_till_cloudflare_leaves(previous_ray_id)`**: budget **30 s**, check every 1 s. Return as
soon as Cloudflare is gone. If the ray id changed, Cloudflare reissued the challenge: restart the
timer with a **12 s** budget. In that phase, a new checkbox or "taking longer" means
`Cloudflare has detected us. Exiting ...` + raise. A timeout means
`Cloudflare has not given us a captcha. Exiting ...` + raise. If the outer 30 s budget runs out,
print `Cloudflare is taking too long to verify Captcha Submission. Exiting ...` + raise.

**Widget flow (`solve_widget_cf`)**:
1. `wait_for_widget_iframe` polls every 0.75 s and returns `"bot_not_detected"` when Cloudflare
   disappears. That means: wait for the document and return.
2. If finding the widget raised `ShadowRootClosedException`: sleep 0.75 s, then
   `click_clf_checkbox_widget`. That is a **coordinate click** on the Turnstile parent rect at
   `x = rect.x + 30 ± rand(-5..5)` and `y = rect.y + rect.height/2 ± rand(-5..5)`, done as a
   hidden-cursor jump + `click_at_point(skip_move=true)`.
3. Otherwise loop with a **16 s** budget: if already successful, return. If there is a checkbox,
   do a hidden-cursor human click, then `wait_till_cloudflare_leaves_widget`, then wait for the
   document. Sleep 1 s between checks.

**`wait_till_cloudflare_leaves_widget`**: budget **30 s**, check every 1 s. `issuccess` → return.
`isfailure` or `is_taking_long` → `Cloudflare has detected us. Exiting ...` + raise. If Cloudflare
is gone → return. Timeout → raise.

Keep all user-facing messages byte-identical. Every timeout and poll interval goes in a
`CloudflareTimings` struct whose `Default` equals the Python values, so tests can shrink them.

#### 4.3.3 Bypass modes (our API)
```rust
pub enum CloudflareMode {
    Off,            // default for driver.get(...): no detection, no bypass (Python bypass_cloudflare=false)
    Auto,           // Python bypass_cloudflare=true: detect, then full-page or widget flow (§4.3.2)
    FullPageOnly,   // solve only the "Just a moment..." interstitial; leave widgets alone
    WidgetOnly,     // solve only embedded Turnstile widgets (forms, logins)
    WaitOnly { timeout: Duration },  // never click; wait for a non-interactive/managed challenge or invisible Turnstile to clear by itself
    Manual,         // detect, then driver.prompt_to_solve_captcha() (ASCII banner + beep), then re-check
    AutoThenManual, // Auto first; on CloudflareDetectionException fall back to Manual (non-production only)
}
```
- Every navigation method (`get`, `open_link_in_new_tab`, `get_via`, `google_get`,
  `get_via_this_page`) takes `bypass_cloudflare`. In Rust, `impl Into<CloudflareMode>` so that
  `true`/`false` map to `Auto`/`Off`. That keeps the Python signatures working.
- `detect_and_bypass_cloudflare()` = `Auto`. Add `detect_and_bypass_cloudflare_with(mode)`.
- New scraper option `cloudflare: CloudflareMode` (default `Off`). It applies to every navigation
  inside the scraper fn unless a call passes its own value.
- In production (`IS_PRODUCTION`), `Manual` and `AutoThenManual` act like `Auto`, because no one
  is there to solve.
- **Turnstile token**: add `get_turnstile_token() -> Option<String>`. It reads the
  `cf-turnstile-response` value after a widget solve, for forms that submit the token.
- **Proxy Timeline integration**: when bypass raises `CloudflareDetectionException`, report
  `banned()` on the current proxy lease. When `max_retry` is set, the retry gets a different
  proxy (§6.2).
- **Clearance handoff to `@request` (speed feature)**: add
  `driver.export_clearance() -> Clearance { cookies, user_agent, proxy, origin }`. A
  `Request::with_clearance(clearance)` reuses `cf_clearance` and `__cf_bm` with the **same** proxy,
  the same UA and a matching TLS profile. That way one browser solve can unlock thousands of fast
  HTTP requests. Document that the clearance stops working if the IP, UA or fingerprint changes.
- PerimeterX: detection only, as in Python. `Manual` mode may prompt for it. Do not write a PX
  solver unless the user asks.

#### 4.3.4 Tests
- Unit: build fake pages with the local axum test server. Use a fake "Just a moment..." title, a
  fake widget (Turnstile parent + iframe + `#success`/`#fail` states) and a ray-id change. Run the
  state machine with shrunken `CloudflareTimings` and assert each branch and message.
- e2e (`#[ignore]`): `https://nopecha.com/demo/cloudflare` (full page) and a public Turnstile demo
  page (widget). Save a screenshot on failure.

### 4.4 Human behaviour (full spec)

Put it in `crates/gc-driver/src/human/`: `curve.rs`, `params.rs`, `cursor.rs`, `typing.rs`,
`scroll.rs`, `timing.rs`. Port `botasaurus_humancursor` (files `human_curve_generator.py`,
`calculate_and_randomize.py`, `web_adjuster.py`, `web_cursor.py`) exactly, then add the
extensions in §4.4.4.

#### 4.4.1 Mode switching (parity)
- `enable_human_mode()` creates a `WebCursor` on first use. It has a random `_dot_name` (random
  letters) and `origin = [0, 0]`. `disable_human_mode()` only flips the flag, and the cursor
  position persists.
- `with_human_mode(driver, f)` turns human mode on for `f` and restores the previous state
  afterwards. Every coordinate and drag method goes through it: `click_at_point`,
  `move_mouse_to_point`, `move_mouse_to_element`, `move_mouse_here`, `mouse_press`,
  `mouse_release`, `mouse_press_and_hold`, `drag_and_drop`, `drag_and_drop_to`. So **these always
  move like a human**, even when human mode is off.
- `with_human_mode_hidden_cursor` does the same but sets `show_cursor_movements = false`
  (Cloudflare uses it).
- `click()` / `Element::click()` use `cursor.click(element, skip_move)` **only** when human mode
  is on. Otherwise they use a plain CDP click on the element centre, as in Python.
- `iframe` / `Element` coordinates go through `_get_x_y_with_iframe_offset`, and rects come from
  `_get_bounding_rect_with_iframe_offset`. Port both carefully, because clicks inside nested
  iframes depend on them.

#### 4.4.2 Trajectory (`HumanizeMouseTrajectory` + `BezierCalculator`)
- Boundaries: the bounding box of `from` and `to`, widened by `offset_boundary_x/y`.
- Internal knots: `knots_count` random integer points inside the boundaries (uniform choice from
  the integer range).
- Bézier curve through `[from] + knots + [to]` using Bernstein polynomials. Point count
  `= max(|dx|, |dy|, 2)`. **Use `f64` and compute binomials with lgamma or iteratively**, because
  a factorial overflows for long curves.
- Distortion: for each interior point, with probability `distortion_frequency`, add
  `Normal(distortion_mean, distortion_st_dev)` to **y only**. Endpoints stay fixed.
- Tween resample to `target_points`:
  `index = floor(tween(i/(target_points-1)) * (len-1))`.
- Port these easing functions (from pytweening): `easeInOutQuad`, `easeOutQuad`,
  `easeInOutSine`, `easeInOutCubic`, `easeInOutQuint`.

#### 4.4.3 Random parameters (`generate_random_curve_parameters`)
- Viewport from JS: `clientWidth/clientHeight` with fallbacks. The "safe zone" is 15 %–85 % of
  each axis.
- `tween`: a random choice from the 5 easings above. **Upstream bug:** `HumanizeMouseTrajectory`
  reads the kwarg `tweening` but is called with `tween=`, so Python always uses `easeOutQuad`.
  Implement the **intended** behaviour (random tween), and log this in `PARITY.md`.
- `offset_boundary_x/y`: choose a bucket from `[20..45), [45..75), [75..100)` with weights
  `[0.2, 0.65, 15]` (yes, 15: keep that weighting), then a uniform integer in it.
- `knots_count`: from 1..=10 with weights
  `[0.15, 0.36, 0.17, 0.12, 0.08, 0.04, 0.03, 0.02, 0.015, 0.005]`.
- `distortion_mean` ∈ {0.80..1.09} and `distortion_st_dev` ∈ {0.85..1.09} (integer/100).
  `distortion_frequency` ∈ {0.25..0.69}.
- `target_points` from distance `d`: buckets ≤500 → 40–50 steps, ≤1000 → 50–60, ≤1500 → 60–70,
  ≤2000 → 70–80, else 80–100 (base 2202). Formula
  `steps = min + d/base*(max-min)`, times `uniform(0.9, 1.1)`, floor, clamped to the bucket.
- If origin **or** destination is outside the safe zone, then offsets = 1 and knots = 1 (a
  near-straight path near the edges).
- `steady=true` → offsets 10, distortion `(1.2, 1.2, 1.0)`.
- The element target point is `rect.x + width*U(0.20..0.79)` and `rect.y + height*U(0.20..0.79)`,
  unless `relative_position` is given. Elements with zero width or height → print
  `Could not find position for …` and don't move.
- `is_jump=true` → a single `mouseMoved` to the target.

#### 4.4.4 Events, timing, cursor overlay
- Every curve point → `Input.dispatchMouseEvent{type:"mouseMoved", x, y}`. While dragging or with
  the mouse pressed, add `button:"left"` and sleep 3 ms after each point when the overlay is
  shown.
- Press: `mousePressed` with `buttons=1`, `button=left`, `clickCount=1`. Release:
  `mouseReleased` with `buttons=0`.
- Click sequence: move → `random_natural_sleep` (170–280 ms) → press → hold for
  `click_duration` or 170–280 ms → release → 170–280 ms. `number_of_clicks` repeats this.
  `release_condition` polls every `release_condition_check_interval` and always releases in a
  `finally`.
- `scroll_into_view_of_element`: if the target isn't fully in the viewport, call
  `scrollIntoView` and then sleep `U(0.8, 1.4)` s. For coordinate targets, find the element at
  that point first. Skip this when the point is an iframe.
- `drag_and_drop`: move to the source → press → move to the target with `is_mouse_pressed=true`
  → release. `control_scroll_bar(el, amount, orientation)`: port it as well.
- The overlay shows a 5 px red dot (`#E7010A`, `position:fixed`, `z-index:999999`,
  `pointer-events:none`). It is stored on `HTMLMarqueeElement.prototype[<dot_name>]` so it doesn't
  pollute `window`. It is updated on every point when `show_cursor_movements` is true. Add
  `delete_cursor()`. Add a scraper option `show_cursor: bool` (default: true when not headless,
  false when headless), so the overlay can be turned off in production.
- **screenX/screenY fix**: CDP-dispatched mouse events report `screenX == clientX`. Python
  patches `MouseEvent.prototype.screenX/Y` getters (once per page, guarded by `<dot_name>+'t'`).
  Port it. Also record in `PARITY.md` that this patch can be detected (the getter is not native).
  As a separate task, check whether running it from `Page.addScriptToEvaluateOnNewDocument` in an
  isolated world, or using `Emulation`/window-position settings, removes the need for the patch.

#### 4.4.5 Extensions (ours; active only in human mode, off in parity mode)
Python types and scrolls like a robot: `type()` sends instant `char` events, and `scroll()` uses
JS `scrollBy({behavior:'smooth'})`. Add a `HumanProfile` (scraper option `human: HumanProfile`,
default `HumanProfile::parity()` = exact Python behaviour):
| Field | Behaviour when set |
|---|---|
| `typing: TypingStyle` | `Instant` (parity) or `Human { wpm: 180..=320, jitter, typo_rate: 0.0..0.03, think_pauses }`. Send a real `keyDown`/`char`/`keyUp` sequence for each key, with key codes and modifiers. Shift for capitals and symbols. Delay between keys is log-normal around the WPM. Short extra delays after spaces and punctuation. An optional typo picks an adjacent key on a QWERTY map, then backspaces it. Focus by a human click on the field first. |
| `scrolling: ScrollStyle` | `JsSmooth` (parity) or `Wheel` = `Input.dispatchMouseEvent{type:"mouseWheel"}` at the cursor position. Bursts of 3–8 ticks of ±100 px with eased deltas, 20–60 ms between ticks and 150–600 ms between bursts. Sometimes scroll back a little. `scroll_to_bottom` and `scroll(by)` use it. |
| `idle: IdleStyle` | `None` (parity) or `Jitter`: while the scraper waits (`sleep`, `wait_for_element` polling, Cloudflare waits), make small (≤ 3–15 px) occasional curved moves. |
| `reading_pause` | After `get()` finishes, pause for a random time scaled by `page_text` length (capped). |
| `click_hesitation` | Sometimes overshoot the target by a few pixels and correct it before clicking. |
| `seed: Option<u64>` | Deterministic RNG (`rand_chacha`) for reproducible tests. None = OS entropy. |

`short_random_sleep` = `U(2,4)` s and `long_random_sleep` = `U(6,9)` s, rounded to 2 decimals
(parity).

#### 4.4.6 Tests
- Unit: curve endpoints are exact. The point count equals `target_points`. Distortion only
  changes y. Bucket weights are checked statistically over 10k samples with a fixed seed. The
  tween functions match pytweening values (golden fixture). The step-count table is tested at the
  bucket edges.
- e2e: a local page records `mousemove`/`mousedown`/`mouseup`/`keydown`/`wheel` events. Assert
  more than 30 moves before a click, no two consecutive moves with the same timestamp, no
  teleport longer than X px except with `is_jump`, keydown/keyup pairs during human typing,
  `isTrusted === true` on every event, and correct `screenX` values.

### 4.5 CDP rules that protect stealth
- Copy the domains botasaurus-driver enables. Do **not** enable `Runtime` globally just to
  evaluate JS. Use the approach `tab.py` uses (inspect how `evaluate`/`run_js` is implemented
  there) and an isolated world where Python uses one.
- Don't set `navigator.webdriver` via JS patches. Rely on a real Chrome with clean flags.
- One websocket per tab target. Use a lock-free event bus (`tokio::broadcast` per domain) for
  `before_request_sent` / `after_response_received`.

---

## 5. Stealth additions (gc-stealth)

### 5.1 WebRTC leak blocking (must have)
`WebRtcPolicy` enum, set from the scraper options:
| Variant | Effect |
|---|---|
| `Default` | Chrome default. **Not allowed when a proxy is set.** Upgrade it to `ProxyOnly` and log a warning. |
| `ProxyOnly` (**default**) | Before launch, write `webrtc.ip_handling_policy = "disable_non_proxied_udp"`, `webrtc.multiple_routes_enabled = false` and `webrtc.nonproxied_udp_enabled = false` into the profile's `Default/Preferences` JSON (merge, don't clobber). Also pass `--force-webrtc-ip-handling-policy=disable_non_proxied_udp`. WebRTC keeps working, but only through the proxy, so the real IP never shows. |
| `PublicOnly` | `default_public_interface_only`. Hides LAN IPs but can still show the public IP. Use only without a proxy. |
| `Disabled` | `ProxyOnly` plus a `run_on_new_document` script that removes `RTCPeerConnection`/`RTCDataChannel`/`webkitRTCPeerConnection`. Opt-in only, because a missing WebRTC API is itself a fingerprint. Document this. |

Also block local IP exposure through mDNS: keep Chrome's mDNS obfuscation on (no
`--disable-features=WebRtcHideLocalIpsWithMdns`).

**Acceptance test (e2e):** launch with a proxy, create an `RTCPeerConnection` with a public STUN
server in the page, collect ICE candidates, and assert that no candidate contains the host's real
public IP or any RFC1918 address. Get the real IP with `IPUtils::get_ip()` without a proxy. Also
check manually on `https://browserleaks.com/webrtc`.

### 5.2 Geo-sync (`geo_sync = true`, default on when a proxy is set)
After the proxy is chosen, look up its exit IP (`IPUtils::get_ip_info(proxy)`, cached per proxy
in the timeline). Then apply `Emulation.setTimezoneOverride`, matching `lang`/Accept-Language
(unless the user set `lang`), and `Emulation.setGeolocationOverride` when location permission is
granted. A mismatch between timezone and IP country is a top detection signal.

### 5.3 Hygiene checklist (test in CI with the e2e feature)
- `navigator.webdriver === false`. No `cdc_` globals. `chrome.runtime` shape matches real Chrome.
- The UA string, `navigator.userAgentData` and the request-side TLS fingerprint describe the
  **same** browser and version. When the user overrides `user_agent`, also send a matching
  `Emulation.setUserAgentOverride` with `userAgentMetadata`.
- Run the sites in `reference/botasaurus/bot_detection_tests.py` as `#[ignore]` e2e tests. Save
  screenshots to `target/e2e/`.

---

## 6. Proxy layer and Proxy Timeline (gc-proxy)

### 6.1 Local auth-forwarding proxy (replaces Node proxy-chain)
Chrome cannot take `user:pass@` in `--proxy-server`. For authenticated upstreams
(`http://user:pass@host:port`, `socks5://…`), start a local listener on `127.0.0.1:<random>`.
It handles `CONNECT` and plain HTTP, adds `Proxy-Authorization` (or does the SOCKS5 auth)
upstream, and gives Chrome `--proxy-server=http://127.0.0.1:<port>`. Unauthenticated proxies are
passed straight through (`is_auth_proxy`). Tie its lifetime to the Driver (close on drop).
Because this listener sees every connection, the timeline uses it to switch the upstream
**without restarting Chrome** (sticky vs. rotating, below).

### 6.2 Proxy Timeline
A `ProxyTimeline` is a shared (`Arc`) scheduler that decides **which proxy serves which
task/request at which time** and records every decision.

Config (`proxies.toml`, or build it in code):
```toml
[timeline]
strategy = "round_robin"      # round_robin | random | least_used | weighted | sticky_per_item
rotate_every = "5m"           # time-based rotation (optional)
rotate_every_n_requests = 50  # count-based rotation (optional)
cooldown_on_ban = "10m"       # bench a proxy after a ban signal
max_failures = 3              # failures in a row before cooldown
health_check = { url = "https://api.ipify.org", interval = "2m" }
log = "output/proxy_timeline.jsonl"

[[proxy]]
url = "http://user:pass@1.2.3.4:8000"
weight = 2
country = "US"                # optional; filled by geo-sync if missing
tags = ["residential"]
windows = ["09:00-18:00"]     # optional: only active in these local-time windows

[[proxy]]
url = "socks5://5.6.7.8:1080"
```
Behaviour:
- `next(item) -> Lease`. A `Lease` holds the proxy and reports `success()`, `failure(err)` or
  `banned()` when it is dropped or completed. Ban signals: HTTP 403/429, Cloudflare detection
  (`is_bot_detected`), and the error kinds the user lists.
- Rotation per item (new Driver) and mid-session (switch the local forwarder's upstream on the
  next new connection).
- `sticky_per_item` hashes the item to a proxy so retries and re-runs reuse the same exit IP.
- Retry integration: when a retry follows a ban, the timeline **must** hand out a different
  proxy.
- Every event goes to the JSONL log as one line:
  `{ts, proxy_id, item_hash, scraper, event: lease|success|failure|ban|cooldown_start|cooldown_end|health_ok|health_fail|rotate, latency_ms, exit_ip, country, error?}`.
  Use a background writer task with a bounded channel so logging never blocks scraping.
- `ProxyTimeline::report()` prints a summary for each proxy: uses, success rate, bans, average
  latency and time spent in cooldown. `ProxyTimeline::replay(path)` rebuilds the state from a log
  so long jobs can resume.
- `ProxySource` = `None | Single(String) | List(Vec<String>) (Python parity) | Fn(data) | Timeline(Arc<ProxyTimeline>)`.
  The same `ProxySource` drives `@browser`, `@request`, `IPUtils` and the sitemap fetcher.

> The user's phrase "proxy timeline" was taken to mean the design above. If the user describes
> something different, update this section before you implement Phase 4.

---

## 7. Request side (gc-request)

- `Request` object passed to `@request` fns, with `get/post/put/patch/delete/head/options`.
  Python-requests-like kwargs: `params, data, json, headers, cookies, timeout, allow_redirects,
  verify, browser ("chrome" | "firefox"), os, referer`. Port `request_class.py`, `reqs.py` and
  `headers.py`. The default `referer` is Google, the same as botasaurus.
- `Response`: `status_code, headers, cookies, text(), json(), content, url, ok,
  raise_for_status()`.
- Back it with a `wreq::Client` built with browser emulation, and pool clients per (proxy,
  browser, os). Proxies come from `ProxySource`/timeline (report 403/429 as bans).
- `Request` also needs `.get` helpers that return soupified HTML (`soupify(response)`).

## 8. Utilities (gc-utils)
Port all of these with the same function names:
- `bt`: `write_json/read_json/write_csv/read_csv/write_excel/read_excel/write_html/read_html/
  write_file/read_file/write_temp_*/read_temp_*/zip_files/unzip_file/save_image/upload_to_s3/
  download_from_s3`. Files go to `output/` unless the name contains `/`. CSV and Excel flatten
  nested values to JSON strings and union fieldnames in first-seen order. Check the output
  against Python-generated fixtures.
- `cl` (all of `cl.py`): `select`, `extract_number(s)`, `extract_links`, `extract_emails`,
  `extract_otps`, `extract_ld_json`, `extract_meta_content`, `snakecase(_keys)`,
  `camelcase(_keys)`, `join_link`, `join_dicts`, `rename_keys`, `sort_object_by_keys`,
  `trim_and_collapse_spaces`, `filter_links_by_path`, `base64_decode`, …
- `links`: `Links`, `Filters::*`, `Extractors::*` (fluent, see `links.py`).
- `sitemap`: `Sitemap::new(urls).filter(..).extract(..).links() / .sitemaps() / write_links / write_sitemaps`,
  including robots.txt discovery, gz sitemaps and parallel fetch with cache. Port
  `sitemap_parser_utils.py`.
- `soupify`, `IPUtils::{get_ip, get_ip_info}`, `LocalStorage` (JSON-backed),
  `Profiles` (`profiles.py`), `calc_max_parallel_browsers` (RAM-based, `sysinfo`), `env`
  (`IS_PRODUCTION`, `IS_DOCKER`, `IS_VM`, `IS_IN_KUBERNETES`), `Formats`, `DontCache`,
  `NotFoundException`.

---

## 9. Phases (one at a time, and update PROGRESS.md as you go)

| # | Deliverable | Done when |
|---|---|---|
| 1 | Workspace scaffold, `Error` type, `py_json_dumps`, `Cache` + `FileCacheStorage`, `bt` output (json/csv/xlsx), `@task` runner (sequential, parallel, retry, cache, DontCache, output, error logs without a driver, run_async, async_queue) | Golden cache-key tests pass. `examples/task.rs` writes `output/*.json` identical to Python. |
| 2 | gc-cdp client + Chrome launch (all flags/options) + core Driver: navigation, select, click, type, text/attrs, run_js, cookies, screenshots, close/kill | e2e: open a page, extract h1, screenshot. No zombie Chrome after Ctrl-C. |
| 3 | `@browser` runner with full option parity incl. reuse_driver pool, profiles/tiny_profile, block images/css, debug pause, error logs with page+screenshot | Port Python's README examples into `examples/`, and they behave the same. |
| 4 | gc-proxy: local auth forwarder + ProxyTimeline + WebRTC policy + geo-sync | WebRTC e2e test passes with an authed proxy. The timeline JSONL is written. A ban triggers rotation. |
| 5 | gc-request (wreq emulation, headers, Response) + `@request` runner + `cl`, `links`, `sitemap`, `soupify`, `IPUtils` | JA3/JA4 on `https://tls.peet.ws/api/all` match real Chrome. Sitemap example works. |
| 6a | The rest of the Driver API: iframes (with offset math), shadow roots (open and closed), text-matching selectors, interception, `driver.requests`, downloads, google_get | Every method from the driver.py grep list is implemented or listed as TODO in PARITY.md. |
| 6b | Human behaviour §4.4: curve, params, cursor, overlay, screenX fix, then the §4.4.5 extensions (typing, wheel scroll, idle, hesitation, seed) | §4.4.6 unit and e2e tests pass. Parity mode output looks the same as Python on the event-recorder page. |
| 6c | Bot detection + Cloudflare §4.3: detection, full-page and widget flows, all `CloudflareMode`s, Turnstile token, proxy-ban reporting, clearance handoff to `@request` | §4.3.4 tests pass. The clearance-handoff example does 100 `@request` calls after one browser solve. |
| 7 | `gc-macros` (`#[browser]`, `#[request]`, `#[task]`), `blocking` facade, docs, benchmarks (`criterion`: cache lookups, parsing, request throughput vs Python) | Benchmarks recorded in `BENCHMARKS.md`. |
| 8 | `gc-py`: PyO3 module that exposes `browser`, `request`, `task` decorators, `Driver`, `Request`, `bt`, `cl`, `Cache` with the **same Python names/signatures** so `from geocrawler import browser, Driver` can replace `from botasaurus...` | Python botasaurus README examples run unchanged against our module (only the import line changes). |
| 9 (optional, ask first) | Server/UI/API parity (`botasaurus_server`, `botasaurus_api`): scraper registry, task queue, SQLite, REST API (`axum`), reuse the existing JS frontend | Only after the user confirms. |

## 10. Performance notes (be honest)
- Rust will not make Chrome render faster. The gains come from orchestration (no GIL, thousands
  of async request tasks), the request mode, parsing, cache I/O and lower memory per worker. Pick
  benchmarks that show this, and don't claim speedups you didn't measure.
- Never block the runtime. User closures may be sync. Run them with `spawn_blocking` when they
  are not async.
- Reuse `wreq` clients and CDP connections. Avoid `clone()` of large `Value`s in hot paths. Pass
  `Arc<Value>`.
- Default browser parallelism hint is `calc_max_parallel_browsers()`.

## 11. Testing conventions
- Unit tests sit next to the code. Golden fixtures go in `tests/fixtures/`, made by small Python
  scripts in `tests/fixtures/gen/` (record the Python version used).
- Browser and network tests use `#[ignore]` + `#[cfg(feature = "e2e")]`. Never hit the network in
  plain `cargo test`.
- Use a local `axum` test server for driver tests where you can (deterministic pages, iframes,
  shadow DOM, downloads).
- Every new public fn needs a doc comment that names its Python equivalent, e.g.
  `/// Python: Driver.get_all_links(search=None, wait=SHORT)`.

## 12. Legal / scope
This is a general-purpose scraping framework, the same as upstream (MIT). Keep the
`raise_exception`/`prompt` debugging features. Don't add features aimed at abusing specific
sites, such as credential stuffing or ticket scalping.
