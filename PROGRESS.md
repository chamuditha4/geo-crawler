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

## Phase 3 — `@browser` runner — DONE (all Python options present; two are partial, see below)

Gates on the final tree: fmt, clippy (default + `--all-features`), `cargo test --workspace`,
`cargo test --workspace --features e2e -- --ignored` (18 browser tests: 9 driver + 9 runner; no Chrome left behind).

Implemented (`gc-core/src/browser.rs`, shared pieces in `runner.rs`)
- `Browser` + `BrowserOptions` with every `@browser` option: `parallel` (int or fn), `data`, `metadata`, `cache` (`bool` or `REFRESH`),
  `expires_in`, `cache_storage`, `block_images`, `block_images_and_css`, `window_size`, `tiny_profile`, `wait_for_complete_page_load`,
  `add_arguments` (list or fn), `remove_default_browser_check_argument`, `chrome_executable_path`, `extensions`, `lang`, `headless`
  (bool or fn), `enable_xvfb_virtual_display`, `beep`, `close_on_crash`, `profile`, `proxy` (single / list / fn), `user_agent`,
  `reuse_driver`, `output` (default / name / fn / none), `output_formats`, `raise_exception`, `must_raise_exceptions`, `max_retry`,
  `retry_wait`, `create_error_logs`, `create_driver` (factory), `host`, `port`, plus our `timeout`. Every "fn(data)" option accepts a closure.
- Constructors: `Browser::scraper(async fn(&Driver, D))`, `Browser::named`, `Browser::owned(name, |driver: Driver, d| async move {..})` for closures,
  `Browser::scraper_with_metadata`. `run`, `run_with` (per-call overrides), `run_default_data`, `run_async`, `async_queue`, `close`.
- Runner semantics from `wrapper_browser` / `run_task`: list in -> list out, single in -> single out; `parallel` bounded and order-preserving
  (`Running {n} Browsers in Parallel` for fn); cache hit launches **no** Chrome; list proxy cycles round-robin per call; retry closes the
  failed driver, waits (`Waiting for N`, no "seconds" — as Python), launches a **fresh** one and sets `retry_attempt` / `is_retry` /
  `is_last_retry`; `NotFound` and `must_raise_exceptions` skip retries and close the driver; final failure prints `Task failed for input`,
  writes `error_logs/<ts>/{error.log,page.html,screenshot.png}`, opens DevTools (headless) and pauses on Enter unless
  `close_on_crash` / production, closes the driver, raises or returns `null`; `reuse_driver` keeps a pool on the scraper (`is_new` flips to
  false for reused drivers) and `close()` drains it.
- Extra: process-wide port reservation, so parallel launches can never pick the same debugging port.
- Shared refactor: `@task` now uses the same batch runner / `AsyncResult` / `AsyncQueue` (all Phase 1 tests still pass).
- `examples/browser.rs` is the Python README example; run against the real web it launched 2 parallel Chromes, wrote the JSON and the
  second run was served from cache without launching a browser.

Partial / open
- `proxy`: plain proxies only. Credentialed proxies, the Proxy Timeline variant, WebRTC policy and geo-sync are Phase 4.
- `user_agent`: `Real` and explicit strings only (see Phase 2).
- Python's `create_driver` option is accepted but never used upstream; here it is a real factory hook.
- New options from §3.1 (`webrtc`, `geo_sync`, `cloudflare`, `human`, `human_mode`, `show_cursor`) arrive with their phases (4, 6b, 6c).
- `#[browser]` macro and blocking facade: Phase 7.

## Phase 4 — gc-proxy: local forwarder + Proxy Timeline, WebRTC policy, geo-sync — DONE (tested against the real proxy)

Gates on the final tree: fmt, clippy `--all-targets --all-features -D warnings`, `cargo test --workspace`, and
`GC_TEST_PROXY=... cargo test --workspace --features e2e -- --ignored` (30 browser/network tests, run in parallel; no Chrome,
no `/tmp/bota` folder left). The proxy credential lives only in the `GC_TEST_PROXY` environment variable — never in the repo.

Implemented
- `gc-proxy`
  - `Upstream` (http / socks5 URLs, percent-decoding, `Debug` never prints credentials) and `LocalProxy`: a raw-tokio forwarder on
    `127.0.0.1:<random>` that does CONNECT tunnels and plain-HTTP requests through an authenticated HTTP or SOCKS5 upstream, can swap its
    upstream for *new* connections (live rotation), counts connections / 407s / upstream errors, and tears everything down on drop.
    Tested against independent fake upstreams: auth OK, wrong auth -> 407, dead target -> 502, SOCKS5 (good and bad creds), swap, close,
    200 concurrent tunnels.
  - `ProxyTimeline`: `round_robin | random | least_used | weighted | sticky_per_item`, `rotate_every`, `rotate_every_n_requests`,
    `cooldown_on_ban`, `max_failures`, `health_check`, time `windows`, TOML config + builder, `Lease` (`success` / `failure` / `banned`,
    drop = failure), `ProxySession` (a lease bound to a live forwarder; rotates the upstream mid-session), a replayable JSONL log
    (bounded channel + writer thread, never blocks scraping), `report()`, `replay()`. A retry after a ban always gets a different proxy;
    if none is left the run stops with a clear error instead of reusing the burned one.
  - `fetch_via` (HTTP + HTTPS through a proxy, rustls) and `geo::lookup` (exit IP -> country / timezone / coordinates, cached).
- `gc-stealth`: `WebRtcPolicy` (`Default | ProxyOnly (default) | PublicOnly | Disabled`) with the `Default`-behind-a-proxy upgrade + warning,
  `Default/Preferences` merge (never clobbers), `--force-webrtc-ip-handling-policy`, `RTCPeerConnection` removal for `Disabled`;
  country -> locale table and `Accept-Language`.
- `gc-driver`: credentialed / SOCKS / rotating proxies go through the forwarder (Chrome only sees `http://127.0.0.1:<port>`; credentials
  never appear in argv); WebRTC policy applied before launch; geo-sync (timezone, locale, `--lang`, `Accept-Language`, geolocation after
  `grant_all_permissions`) per tab; proxy session / geo accessors.
- `gc-core`: `ProxySource::Timeline`, options `webrtc`, `geo_sync`, `ban_errors`; per-item lease, outcome reported after each attempt
  (Cloudflare detection or a listed error = ban).
- Client hints: UA overrides now carry matching `userAgentMetadata` (see "Bugs found by the tests").

Bugs found by the new tests (all fixed)
1. `navigator.userAgentData` was **empty** whenever we overrode the UA (headless UA cleanup, since Phase 2; Python has the same flaw): UA said
   Chrome 132, client hints said nothing. Now real hints are read before the override and passed back (`HeadlessChrome` -> `Google Chrome`);
   a custom `user_agent` gets hints + `navigator.platform` derived from that string.
2. `Accept-Language` was sent as `en-US,en;q=0.9;q=0.9` (Chrome adds the weights itself). Found on browserleaks.com, now asserted byte-exact.
3. `grant_all_permissions` failed on Linux (`protectedMediaIdentifier`) — and the first fallback silently granted only the last permission
   because `Browser.grantPermissions` replaces the previous set. Now probes support first and grants the supported set in one call.
4. JS promise rejections with a plain value surfaced as `Uncaught (in promise)` with no message.

What the leak tests prove (real proxy `gateway.2-2.site`, real machine IP 112.134.182.167)
- Control (no proxy, Chrome-default WebRTC): the STUN `srflx` candidate **contains the real public IP** and browserleaks.com/ip shows it.
- Protected (proxy + default policy): zero ICE candidates, no private/LAN addresses, browserleaks.com/webrtc says **"No Leak"**
  (Local IP `-`, Public IP `-`), /ip shows the proxy's exit; `RTCPeerConnection` still exists. Screenshots are in `target/e2e/`.
- Timezone `America/Chicago`, `navigator.language`, `Accept-Language`, `--lang` and geolocation all follow the exit (US).
- Chrome's command line contains neither the password nor the upstream host.

Known limits (honest)
- An HTTP proxy cannot carry UDP, so under `ProxyOnly` WebRTC gathers **no** public candidates (safe, but sites that need WebRTC media
  through the proxy will not work; that needs a UDP-capable SOCKS5 proxy).
- This gateway **rotates the exit IP per connection**. Geo-sync looks up the exit once per proxy, so country/timezone are reliable
  (always US/Chicago here) but the exact IP may differ between the lookup and later page loads. A sticky-session username would fix that.
- `https://` upstream proxies (TLS to the proxy itself) -> `Error::Unimplemented`.
- HTTP 403/429 are not yet auto-detected as bans at driver level (Cloudflare detection arrives with Phase 6c); scrapers/`ban_errors` can
  trigger bans today.
- With `reuse_driver` a pooled browser keeps its proxy lease until `scraper.close()`; failures/bans are reported immediately.
- `@request` / `IPUtils` / sitemap fetcher do not take a `ProxySource` yet (Phase 5).

## Phase 5 — gc-request, `@request` runner, cl, links, sitemap, soupify, IPUtils — DONE

Gates on the final tree: fmt, clippy `--workspace --all-targets --features e2e -D warnings`, `cargo test --workspace`, and
`GC_TEST_PROXY=... cargo test --workspace --features e2e -- --ignored` (46 browser/network tests, all pass; no Chrome or profile
left behind). (The AWS-heavy `--all-features` clippy/test build was not repeated this round — disk — since `s3`/`postgres` code was not touched.)

### Build setup (needed for `wreq`/BoringSSL; NOT committed)
`wreq` builds BoringSSL with gcc + cmake, but its bindings need **libclang**, and this machine has no clang and no sudo. Setup used:
`python3 -m pip install --user libclang`, then an untracked `.cargo/config.toml` (git-ignored) with
`LIBCLANG_PATH=<site-packages>/clang/native` and `BINDGEN_EXTRA_CLANG_ARGS=-I/usr/lib/gcc/x86_64-linux-gnu/12/include`.
On a machine with `sudo apt install clang libclang-dev` none of this is needed.

### What exists
- `gc-request`
  - `Request` (Python `Request` kwargs: params, form/raw/json bodies, headers, cookies, timeout=30, allow_redirects, verify, browser
    (default firefox like Python), os, referer (Google default for GET), user_agent, proxy), `Response` (`status_code`, `headers`,
    `url`, `content`, `text`, `json`, `ok`, `reason`, `raise_for_status` with requests' exact message, `cookies`, `links`,
    `get_next_data`, `get_next_page_props`, `soup`), body size cap (RAM), shared connection pool or `.isolated()`.
  - **Identity**: TLS ClientHello + HTTP/2 settings from `wreq-util`'s real-browser profiles (Chrome 100-149, Firefox 109-151), with
    the header set, values and wire order built by us per browser/version/OS and request style (page load vs `fetch()` GET/POST).
  - Proxy Timeline sessions (current upstream per request; HTTP 403/429 from the site ban the lease), `with_clearance` (cookies +
    UA + proxy + the matching Chrome TLS/HTTP2 profile), `IPUtils::get_ip` / `get_ip_info`, `Sitemap`.
  - `Driver::export_clearance()` in gc-driver (CLAUDE.md §4.3.3) — verified with a strict local gate (see below).
- `@request` runner `Requests` (gc-core): every option of `@request`, per-attempt `Request` with its own proxy (single / cycled list /
  fn / Timeline lease) and user agent, built on the `@task` machinery (cache, retry, parallel, output, error logs, `run_async`, `async_queue`).
  `use_stealth` accepted with Python's exact deprecation message.
- `gc-utils`: `soupify`/`Soup` (select, select_one, text, attr...), `cl` (all of `cl.py`), `links` (`Links`, `Filters`, `Extractors`),
  `LocalStorage`, `Clearance`.

### How it was verified (not just "it compiles")
- **Real Chrome as the oracle** (`tests/fingerprint_e2e.rs`): the installed Chrome 132 and our `Request` both hit `tls.peet.ws`.
  **JA4 identical** (`t13d1516h2_8daaf6152771_02713d6af862`), cipher list, extension set, groups, **HTTP/2 SETTINGS/WINDOW_UPDATE/
  PRIORITY/pseudo-header order identical**, and header names + order + values identical for a page load and for three `fetch()` shapes
  (POST+JSON, GET with Accept, plain GET). Through your proxy the IP changes and the fingerprint does not.
- **Golden tests against the real Python code**: `cl.py` (186 recorded calls), `links.py` (31 filters x 20 URLs, 9 extractors x 20 URLs,
  5 pipelines), `sitemap_parser_utils.py` (lxml-xml parsing, robots rules, `clean_url`, gunzip). Generators in `tests/fixtures/gen/`.
- Local servers for everything else: wire-level header echo, redirects, timeouts, size cap, cookies/clearance matching, sitemap crawl
  (robots discovery, index, gzip, 404, cycle, entities/CDATA, cache behaviour), runner semantics incl. a 403 over a real proxy hop.
- Real web: MDN sitemap 68,130 URLs over 11 files; sitemaps.org 84 URLs; `IPUtils` agrees with an independent lookup.
- Clearance handoff: one browser visit, then 100 gated requests in 133 ms; the same gate rejects a plain client, a mismatched UA and a
  Firefox identity.

### Bugs found by the tests (all fixed)
1. `wreq`'s `RequestBuilder::header()` **appends** (its docs say "replaces"): two `User-Agent` and two `sec-fetch-site` lines on the wire.
2. `wreq-util`'s Chrome 132 profile used the **ALPS codepoint of Chrome 133** (extension 17613; real 132 sends 17513). Fixed per version.
3. `wreq-util` header sets are not the browser's: no `upgrade-insecure-requests` / `sec-fetch-user`, `accept-encoding` last and with
   `wreq`'s own value (`zstd,gzip,deflate,br`) instead of Chrome's `gzip, deflate, br, zstd`. Replaced by our own ordered builder.
4. A shared client resumes **TLS sessions across proxies/identities** (`pre_shared_key` in the ClientHello is a linking signal) ->
   `.isolated()`, automatic with a proxy session or clearance.
5. Dead-profile sweep race (Phase 2 code): concurrent launches could delete each other's brand-new profile folder. Now claimed
   profiles and anything younger than 60 s are never touched; regression test launches 8 Chromes at once.
6. `cl` port gaps found by the goldens: Unicode digits in `extract_number(s)`, `urlparse` scheme handling (`mailto:`), `urlunparse` for
   relative URLs, Python's `last_segment_equals(list)` quirk.

### Known limits (honest)
- **Firefox profiles are unverified**: no Firefox is installed here, so its header order/values come from knowledge of Firefox, not from
  an oracle. TLS/HTTP/2 come from `wreq-util`. Chrome is the verified path.
- Chrome's `fetch()` header order has three observed shapes (POST+body, GET+Accept, plain GET). Other combinations (e.g. POST with a custom
  Accept, multipart) fall back to the nearest shape and are unverified.
- `Response.history` (redirect chain) and a persistent cookie jar across calls are not implemented (Python's `Request` is stateless per call too).
- Chrome profiles exist for versions 100-149 only; a clearance from a newer/older browser uses the nearest profile at or below its version.
- `IPUtils::get_ip` gives up after 5 rounds (Python retries forever).
- A rotating residential gateway occasionally drops a connection mid-body (~1 in 9 here): use `max_retry`.
- **Geolocation databases disagree about residential proxy ranges**: for the same provider `ip-api.com` (used by geo-sync) says
  Dallas / `America/Chicago` while `ipinfo.io` says New York / `America/New_York`. A leak-test site using another database can see a
  1-hour timezone mismatch. Possible fix (not done): query two databases and pick consensus, or let the user pin the timezone.
- The sitemap cache shares Python's `cache/sitemap/` layout but not Python's bug of caching `[]` for an already-visited sitemap.

## Phase 6a — rest of the Driver API — DONE (6b human behaviour and 6c Cloudflare are still to do)

### What exists (`crates/gc-driver`)
- `scope.rs` — one selection engine for **page / element subtree / iframe document / shadow root**, all through the
  DOM domain (no `Runtime` for plain selection, CLAUDE.md §4.5). Closed shadow roots, nested shadow roots and nested
  iframes need no special cases. **Cross-site iframes** (their own CDP target, Python's `IframeTab`) are reached
  through a second connection to that target; their coordinates are offset by the host `<iframe>`'s content box.
- `element.rs` — rewritten: `select/select_all/count/wait_for_element/is_element_present/select_iframe`,
  `get_iframe_by_link`, `get_shadow_root`, `parent/children/all_parents/get_parent_which_*`, `get_link(s)`,
  `get_image_link(s)`, `clear/set_value/set_text/check/uncheck/select_option`, scrolling, `upload_file(s)`,
  `get_bounding_rect(abs)`, `get_bounding_rect_with_iframe_offset`, element screenshot, `download_video`,
  `DetachedElement` detection (`isConnected`, like `raise_if_disconnected`).
- `driver_ext.rs` — text finders (contains/exact, `type`), `click_element_containing_text`, label API
  (`type_by_label`, `get_input_by_label`, `check/uncheck_element_by_label`), form helpers, links, scrolling, uploads,
  `get_element_at_point`, `is_in_page`, `wait_for_page_to_be`, `get_via_this_page`, `google_get`
  (consent flow), `get_js_variable`, `prevent_fetch_spying`, `download_file`, `save_element_screenshot`, storage and
  profile accessors, `sleep_forever`.
- `interception.rs` — `before_request_sent`, `after_response_received`, `Responses`, `collect_response(s)`,
  `DriverResponse` (`get_decoded_content`, `get_json_content`). A panicking handler does not kill the listener.
- `page_requests.rs` — `driver.requests`: `get/post/get_many/get_many_simultaneous` as in-page `fetch()`.
- `storage.rs` — `driver.local_storage` (+ cookies-and-local-storage helpers). `profile.rs` — `Profiles` / `Profile`,
  `profiles.json` byte-compatible with Python's (golden fixture generated by the real Python module).

### How it was verified
- `tests/api_e2e.rs` (9 tests, real Chrome, local axum server; `google_get` additionally hits the real web):
  - **iframe offsets are checked with real, trusted mouse events and a control run**: clicking at the frame-local
    centre must miss; clicking at the offset-corrected centre must hit — for a bordered single iframe, a nested
    iframe and a cross-site (out-of-process) iframe. A second, independent ground truth (iframe border box + border +
    padding read from the DOM) matches to < 0.5 px, and the cross-site offset is asserted to be exactly (14, 39).
  - open, closed, and closed-inside-open shadow roots (`host.shadowRoot === null` verified) are selectable and clickable.
  - text finders (contains / exact / case sensitivity / `type` / attribute matches / polling really waits), labels
    (`for=`, wrapping, parent label, error cases), forms (`select_option` by value/index/label, change events),
    uploads (single, multiple, all error branches), tree navigation, detached elements.
  - interception (requests and responses collected, panicking handler survives), in-page `fetch` requests (JSON
    post, quotes in URLs, timeouts, 4xx/5xx/network errors, the worker-pool semantics, `prevent_fetch_spying` hides
    requests from a page-level `fetch` wrapper), storage with quotes in keys/values, page-state waits.
  - `google_get` against `tls.peet.ws`: the server really saw `referer: https://www.google.com/`.
- `tests/cwd_e2e.rs`: `profiles.json` equals the Python-written golden file; element screenshot is a real PNG of exactly
  the element's box; `download_file` waits for the finished file and the content matches.
- Gates: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --features e2e -- -D warnings`,
  `cargo test --workspace`, and `cargo test --workspace --features e2e -- --ignored` (with `GC_TEST_PROXY`) all pass;
  no Chrome process or temp profile is left behind.

### Bugs found by the tests (all fixed)
- Python-style offset math **double-counted** iframe positions for same-process frames (`DOM.getContentQuads` is already
  in top-level coordinates) and **missed the iframe border + padding** for out-of-process frames (quads are the border
  box). Found only because the test clicks for real and compares against a DOM ground truth.
- A removed element still resolved (`DOM.resolveNode`) and silently returned stale data; now `DetachedElement`.
- Cross-site iframes have no `contentDocument` in the DOM tree: needed the separate-target path above.
- Referrers: an `https` referrer is (correctly) stripped when navigating to plain `http`, so referrer checks run against
  a real https server.

### Not in 6a (listed so nothing is silently missing)
`click_at_point`, `move_mouse_*`, `mouse_press*/release`, `drag_and_drop[_to]`, `enable/disable/is_human_mode_enabled` →
Phase 6b. `get_bot_detected_by`, `is_bot_detected[_by_cloudflare]`, `detect_and_bypass_cloudflare`,
`prompt_to_solve_captcha`, `bypass_cloudflare=true` in `get*` → Phase 6c (`GetOptions::bypass_cloudflare` still returns
`Error::Unimplemented`).

### Known limits (honest)
- `download_video` (MediaRecorder) is ported but has no automated test (needs a playable video + codecs in CI).
- `run_js` on an `<iframe>` *element* runs in the parent document with the iframe as `el` (select inside the iframe and
  call `run_js` on that element to run in the frame's context).
- Firefox-only behaviours and OOPIF iframes nested *inside* an OOPIF are not exercised.
## Phase 6b — human behaviour — DONE (6c Cloudflare still to do)

### What exists (`crates/gc-driver/src/human/`, `human_api.rs`)
- `curve.rs` / `params.rs` — Bézier + Bernstein, y-only distortion, tween resampling, the five `pytweening` easings,
  random parameters (offset buckets with upstream's 0.2/0.65/**15** weights, knot weights, step-count buckets, 15–85 % safe
  zone, `steady`). Golden-tested against the real Python modules (`tests/fixtures/gen/gen_human.py`).
- `cursor.rs` — `WebCursor`: scroll-into-view (+ 0.8–1.4 s settle), human moves, `is_jump`, click sequence (170–280 ms
  natural sleeps, hold time, `release_condition`), press/release/press-and-hold, `drag_and_drop`, `control_scroll_bar`,
  the red-dot overlay (`HTMLMarqueeElement.prototype[<random name>]`), `delete_cursor`, hide/show cursor movements,
  the `screenX/Y` fix.
- Mode switching as specified: the flag only affects `click()` / `click_at_point()` / `type()` / scrolling; every
  coordinate and drag method moves like a human even when the flag is off (the cursor is created lazily).
- Extensions (all off in parity mode, see `HumanProfile`): `TypingStyle::Human` (real `rawKeyDown`/`char`/`keyUp`,
  Shift, log-normal delays at a chosen WPM, pauses after spaces/punctuation, QWERTY-neighbour typos fixed with
  Backspace, think pauses), `ScrollStyle::Wheel` (bursts of eased 60–140 px ticks, pauses, scroll-back, exact net
  distance), `IdleStyle::Jitter` (3–15 px curved moves during `sleep()` and element polling), `reading_pause`,
  `click_hesitation`, `event_interval_ms`, `seed` (ChaCha8).
- Options: `DriverConfig` and `BrowserOptions` gained `human`, `human_mode`, `show_cursor` (default: dot only when not headless).

### How it was verified
- 17 unit tests: tween and Bézier values vs Python to 1e-12, endpoints exact, point counts, y-only distortion,
  no overflow on 30 000 px curves, bucket/knot weights over 10 000 samples, step-count buckets at the edges, key maps,
  neighbours, wheel envelope, reading pause, log-normal median.
- `tests/human_e2e.rs` (9 tests, real Chrome, a page that records every event with `isTrusted` and timestamps), each
  with a control run: a human click has > 30 moves before the press, no two consecutive moves share a timestamp, no
  teleports, every event trusted, lands in the 20–79 % core, hold 170–400 ms — control: parity `click()` sends no mouse
  events and its click is untrusted. Same seed → identical path, other seed → different. Typing: keydown/keyup pairs with
  real key codes, Shift only for capitals/symbols, mean gap ≈ 60 ms at 200 wpm with std > 8 ms (control: jitter 0 is
  steadier; parity typing has no key events), typos produce Backspaces and the final text is exact. Wheel: trusted events,
  deltas sum to exactly the requested distance, `scrollY` matches (control: JS smooth scroll sends no wheel events). Idle
  jitter moves only during `sleep()` (control: parity does not). Hesitation shows up in ≈ 30 % of clicks (control: 0 with
  it off). Reading pause adds > 1 s on a 3.5 k-char page. Overlay position/style/removal; no dot in headless by default.
  Drag: every move reports `buttons=1`, release lands on the zone. `press_and_hold` holds until the condition is true.
- **screenX/Y measured in a headful (Xvfb) Chrome**: a raw CDP event reports `screenX == clientX`; after our fix it equals
  client + window position + browser UI height (Python's patch omits the UI height, which a real pointer includes).

### Bugs found by the tests (all fixed)
- Typing was ~30 % slower than the requested WPM because CDP round-trips were added on top of the interval; the interval
  now includes them.
- A drag that started on previously-selected content began a native drag-and-drop in Chrome (`dragstart` → `pointercancel`);
  that is real browser behaviour, the test page now disables selection.

### Not done / honest limits
- Python's `with_human_mode*` wrappers are expressed as "the cursor is created on demand"; there is no closure-based
  `with_human_mode(driver, f)` helper (the flag is never touched by the coordinate methods).
- The patched `screenX/Y` getters are non-native and therefore detectable (`Function.prototype.toString`). Alternatives
  (isolated world, real OS-level input through X11 in the Xvfb mode) are listed in PARITY.md as an open research item.
- Parity with Python's event stream was verified by reading the Python code and by unit/golden tests of the maths; Python
  itself cannot be run here (its package needs the missing `deprecated` module and a Chrome driver stack), so there is no
  side-by-side recording.
## Phase 6c — bot detection + Cloudflare — DONE (verified against the real Cloudflare)

### What exists (`crates/gc-driver/src/cloudflare/`)
- `detect.rs` — `Opponent` (`"Cloudflare"` / `"PerimeterX"`), `get_bot_detected_by()` in Python's order (title, visible
  Turnstile with the `:not(#cf-invisible-turnstile …)` selector, PerimeterX text), `is_bot_detected[_by_cloudflare]`,
  ray id, Turnstile host, widget content, checkbox, success/failure/"taking longer" checks.
- `full_page.rs`, `widget.rs`, `wait.rs` — Python's state machines ported branch by branch with `CloudflareTimings`
  (defaults = Python's 0.75 s / 16 s / 1 s / 30 s / 12 s …) and byte-identical messages; hidden-cursor jump + click.
- `mod.rs` — all seven `CloudflareMode`s (`Off`, `Auto`, `FullPageOnly`, `WidgetOnly`, `WaitOnly{timeout}`, `Manual`,
  `AutoThenManual`; `Manual*` act like `Auto` in production), `detect_and_bypass_cloudflare[_with]`,
  `prompt_to_solve_captcha` (banner + beep), `get_turnstile_token` / `wait_for_turnstile_token`, `cloudflare_log()`.
  A `CloudflareDetectionException` also bans the current Proxy Timeline lease (the retry gets another proxy).
- Navigation: `GetOptions::bypass(true | mode)`; scraper/driver option `cloudflare` (default `Off`) applies to every
  navigation unless the call says otherwise.
- Clearance handoff: `examples/cloudflare.rs` — one browser solve, then 100 plain-HTTP requests with the exported clearance.

### Verified against the real thing (nopecha.com demos, headless Chrome 132)
- Full-page interstitial: **solved 3/3**, then `export_clearance()` → **100/100 HTTP requests passed the wall**
  (browser solve ≈ 10 s, 100 requests ≈ 6.5 s over the real network).
- Turnstile widget demo: solved 3/3, token received.
- Via the user's proxy gateway the interstitial stays on "Verifying…" for > 16 s (slow/low-reputation exit): the solver
  gives up with Python's message; `CloudflareMode::WaitOnly` is the mode for that case. Not fixable on our side.

### The bug the real site exposed (and why it matters beyond Cloudflare)
Headless failed 5/5, headful (Xvfb) passed. Comparing 40+ fingerprint properties between the two found nothing, until the
user agent was read **inside the cross-site iframe**: it said `HeadlessChrome/132` (and an 800 px screen). Cross-site
iframes and workers are separate CDP targets; `Network.setUserAgentOverride` on the page never reached them, and
Turnstile runs in exactly that iframe. Fix: `Target.setAutoAttach` (flat sessions, `waitForDebuggerOnStart`) on every
tab; each child target — nested ones included — gets the page's UA/metadata, timezone, locale, geolocation overrides
before it runs and is then resumed. After the fix headless passes 3/3. (Python's botasaurus has this leak.)

Other real-site findings, all fixed: the real Turnstile host is a *sibling* of the response `<input>` inside its parent
(Python finds it by hit-testing, we search the parent's subtree); a page can hold an invisible auto-widget before the
visible one (we pick the first with a box); Cloudflare now randomises element ids, so `#success`/`#fail` no longer exist
(we keep them and add the stable "Success!" / "Verification failed" panels and the filled token input).

### Tests
`tests/cloudflare_e2e.rs` (7 tests, fake pages that mirror the real structure: closed shadow root → cross-site iframe →
closed shadow root with the checkbox): detection incl. invisible Turnstile and PerimeterX; full-page solve with a
trusted click and restored cursor settings; every failure branch with Python's exact message under shrunken timings;
widget ok / fail / slow / no checkbox; coordinate click on an uninspectable widget (position asserted ±5 px); every
mode (FullPageOnly/WidgetOnly/WaitOnly/Manual/AutoThenManual); ban reported on the lease; UA/brands identical in page,
workers, cross-site frame and a worker inside that frame. `tests/cloudflare_real_e2e.rs` (`#[ignore]`, real web,
screenshots to `target/e2e/` on failure).

### Known limits (honest)
- No guarantee against "all" Cloudflare protections (we said so from the start): the verdict depends on the exit IP's
  reputation, on Cloudflare's current rules and on fingerprint details; PerimeterX has no solver (as in Python).
- Inside a cross-site iframe a headless Chrome still reports an 800×600 `screen` (device-metrics overrides are not
  honoured by that target); headful (`enable_xvfb_virtual_display`) has no such gap and is the strongest setting.
- `(hover: hover)` / `(pointer: fine)` are false in headless Chrome (a desktop-impossible value); neither
  `--blink-settings` nor `Emulation.setEmulatedMedia` changes it, and a JS patch is not allowed by §4.5. It did not
  matter for the demos (tested), but it is a known tell.
## Phase 7 — macros, blocking facade, benchmarks — DONE

### Done
- `gc-macros`: `#[browser(..)]`, `#[request(..)]`, `#[task(..)]`. The attribute turns the function into one that returns the
  configured scraper (`scrape_heading().run(data).await`); every `key = value` is the builder call `.key(value)`, a bare
  `key` is `.key(true)`, closures map to the `*_fn` variants, `output = None | "name" | fn` map like Python, a third
  parameter selects the metadata constructor, the function's name is the cache namespace/output file. Tests
  (`crates/geocrawler/tests/macros.rs`) check retry, cache folder name, metadata, closures, raise_exception, `@request`
  and (without launching Chrome) that `@browser` applies its options.
- `geocrawler::blocking`: `Driver` and `Element` mirror all 166 non-generic async methods (generated from the source
  signatures by `tools/gen_blocking.py`; generic ones and `new/close` are hand-written; sync methods via `Deref`);
  `Browser` / `Requests` / `Task` take **sync closures** run on `spawn_blocking` (a slow user function never blocks the
  runtime; 4×300 ms items finish in < 0.9 s with `parallel(4)`); `block_on` works from a plain thread (global runtime), a
  multi-thread worker and a blocking thread.
- Gates run: `cargo fmt --check`, `cargo clippy --workspace --all-targets --features e2e -- -D warnings` clean; the new
  unit/integration tests pass.

### Benchmarks (`BENCHMARKS.md`, `crates/geocrawler/benches/core.rs`, `benchmarks/py_bench.py`)
Measured, Rust vs Python on the same machine and the same local server: parsing 45× faster, `cl` 6–17×, 1000 concurrent
GETs 32× (client overhead only, loopback), cache key 2.4×, parallel cache existence checks 4.3×. **Single cache file
operations are slower in Rust (1.2–2.3×)** because each hops to tokio's blocking pool; documented, not hidden.

### Gates
`cargo fmt --check`, `cargo clippy --workspace --all-targets --features e2e -- -D warnings`, `cargo test --workspace` and
`cargo test --workspace --features e2e -- --ignored` (real proxy, real Cloudflare demos) all pass. (A doc example marked
`ignore` is *run* by `-- --ignored`; the macro docs now use `text` blocks.)
## Phase 8 — PyO3 bindings (`gc-py`) — DONE for the README surface; gaps listed below

### What exists
- `crates/gc-py` (module `geocrawler._native`, abi3 ≥ 3.9, built with `maturin develop`) + the Python package
  `crates/gc-py/python/geocrawler/`: `from geocrawler import browser, request, task, Driver, Element, Request, Response,
  soupify, Cache, DontCache, bt, cl, Formats, Lang, UserAgent, WindowSize, Wait` and all 25 exception classes
  (`DriverException` base, same names as botasaurus). The original import paths also work
  (`geocrawler.browser`, `.request`, `.task`, `.soupify`, `.cache`, `.dontcache`, `.bt`, `.cl`, `.lang`, ... — the
  `browser`/`request`/`task` modules are *callable*, so `from geocrawler import browser` is the decorator).
- Decorators accept bare (`@browser`) and parameterised (`@browser(parallel=4, ...)`) forms, per-call overrides
  (`f(data, parallel=2)`), `data=`/`metadata=` (a 3-parameter function receives metadata), `run_async=True`
  (`AsyncResult.get()/is_completed()`), `async_queue=True` (`put(items, metadata=)`/`get()`, de-duplicated, flattened),
  `DontCache`, `must_raise_exceptions=[ExceptionClass]`, and re-raise the user's **own** exception with
  `raise_exception=True`. Unknown options raise `TypeError`; unsupported ones (`cache_storage`, `create_driver`) raise
  `NotImplementedError` — nothing is silently ignored.
- `Driver`: 117 of the 130 public names in `driver.py` (properties like `title`/`current_url`/`page_html` are properties, as in
  Python), `Element`, `driver.requests`, `driver.local_storage`, `driver.profile`, event handlers, human mode. Every call
  releases the GIL while Chrome works. `Request`/`Response` (all verbs, `params/headers/cookies/data/json/timeout/...`).
- `bt` (12 functions), `cl` (17), `Cache` (static API subset) with botasaurus's names and defaults.

### Verified
`crates/gc-py/tests` (pytest, 17 tests, real Chrome, local server): the README "scrape heading" examples for `@browser` and
`@request` run with **only the import line changed** (`from geocrawler.browser import browser, Driver`), output files match
the botasaurus layout, caching/DontCache/retry/metadata/async/queue, exception mapping (`ElementWithSelectorNotFoundException`
and `must_raise_exceptions`), parallel browsers keep input order, `Driver`/`Element` API, `driver.requests`, local storage, CDP
handler callbacks from Python, human-mode click, `Request` verbs. The Rust gates (`fmt`, `clippy -D warnings`) stay clean.

### Gaps (honest)
- Not bound: `Tab` objects (`switch_to_tab`, `open_link_in_new_tab` returns nothing), `run_cdp_command` takes `(method, params)` dicts
  instead of `cdp.*` objects (the Python `cdp` module has no equivalent), `collect_response` returns a dict (no
  `.get_decoded_content()`), `Cache` utility methods beyond `put/get/has/hash/delete/clear/set_cache_directory`,
  `Sitemap`/`Links`/`IPUtils`/`LocalStorage`/`Profiles` helper classes, `create_driver`, `cache_storage`.
- A scraper that raises prints Rust's `Task failed for input` line and the exception text, not Python's full traceback
  (the exception itself is re-raised intact when `raise_exception=True`).
- Python's `soupify` is a thin `BeautifulSoup` wrapper (requires `beautifulsoup4`); parsing in the Rust `Soup` is not exposed.
- Not run in `cargo test --workspace` (needs an interpreter and maturin): run `pytest crates/gc-py/tests` after `maturin develop`.

## Phase 9 — server/UI/API (`gc-server`) — DONE for the REST contract; gaps listed below

### What exists (`crates/gc-server`, re-exported as `geocrawler::server`)
- `Server` builder (Python: the `Server` singleton): `add_scraper(ScraperSpec)`, `configure`, `set_rate_limit`, `enable_cache`,
  `data_dir`, `database_file`, `controls`, then `.serve(addr)` (or `.start()` + `gc_server::router(shared)` to embed it).
- `ScraperSpec::from_task/from_requests/from_browser` wrap the Phase 3/5 runners (server overrides as in Python: no output,
  no cache, `raise_exception`, `close_on_crash`, no error logs, metadata passed); `ScraperSpec::new` takes any async fn.
  Options: `display_name`, `get_task_name`, `create_all_task`, `split_task`, `filters`, `sorts`, `views`, `remove_duplicates_by`, `input_js`.
- All 12 filters, all sorts (incl. date sorts and the `no_sort` composite), views (`Field`, `CustomField`, `ExpandDictField`,
  `ExpandListField`, `show_if`, hidden fields) with Python's quirks, `casefy` ported against a golden file made by the real library.
- SQLite `tasks` table with the SQLAlchemy schema/timestamp formats (a `db.sqlite3` is interchangeable), `task_results/tasks/*.json|ndjson`
  and `task_results/cache/<scraper>-<sha256>.json` in Python's layout and key (`json.dumps(sort_keys=True)`).
- Executor: 1 s tick, per-type rate limits (browser 1 / request 30 / task 30), startup repair, parent ("All Task") aggregation,
  abort/delete bookkeeping, result cache, panics become failed tasks.
- Every route in `task_routes.py` (create async/sync, list, get, results, download json/csv/excel, abort, delete, bulk, UI config,
  UI polling, UI list/patch/results), validation messages, CORS headers, error bodies.
- Input validation: a long-lived Node process runs the real `botasaurus-controls` package (`NodeControls`, searched from the data
  dir like Node does from the cwd). If Node or the package is missing, the server prints a warning and accepts data as submitted.
- `bt::csv_text` / `bt::excel_bytes` added to `gc-utils` for the download route.

### How it was verified (no mocks of the thing being tested)
- **Transcript oracle:** the REAL Python `botasaurus_server` (reference clone; only `botasaurus-controls` stubbed) was driven through a
  78-step scripted conversation (`tests/fixtures/gen/server_oracle/`); `tests/oracle.rs` replays the same conversation over HTTP
  against this server and requires an identical transcript (bodies, statuses, CORS, download headers, csv bytes, xlsx cells, pagination,
  every validation message). The recorded transcript was reproduced byte-for-byte by a second independent Python run.
- **Real client:** `tests/api_client.rs` drives this server with the real `botasaurus_api.Api` Python client.
- **Executor behaviour** (`tests/behaviour.rs`): cache hit skips the scraper (file name equals Python's sha256 computed by Python), restart
  repair, abort while running, panic isolation, rate-limit peak concurrency.
- **Real controls** (`tests/node_controls.rs`, `--features e2e -- --ignored`, needs network for `npm i botasaurus-controls`): defaults filled,
  required errors, JS syntax errors, missing package.

### Bugs the oracle found
- the UI results route keeps `hidden_fields` while the plain one removes it; `OPTIONS` answers `text/html` with an empty body.

### Not done / honest limits
- The Next.js UI itself (botasaurus-starter) is not built or run here; only the API it calls is verified.
- Postgres `database_url`, the Kubernetes master/worker executors (`k8s.py`, `master_executor.py`, `worker_executor.py`), `run.py`'s
  CLI/port-killing and the desktop packaging are not ported.
- `DontCache` returned from a server scraper is honoured only if the wrapped runner reports it (the `@task` wrapper does not yet).
- Python scraper functions cannot be registered from `geocrawler` (gc-py) yet: only Rust scrapers.
- Unknown routes answer a JSON 404/405 (bottle answers an HTML page).
- The executor ticks once per second like Python, so a task starts up to 1 s after creation.
