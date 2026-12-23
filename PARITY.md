# Deliberate differences from Python Botasaurus

| Area | Python | geo-crawler | Reason |
|---|---|---|---|
| Cache writes | `json.dump` straight to the final path | write to a temp file then atomic rename | Ctrl-C can no longer leave a half-written entry. Same bytes, same path; corrupted-file deletion on read is kept for old folders. |
| Cache folder listing | `os.listdir` order, `rstrip('.json')` | sorted, `strip_suffix(".json")`, non-`.json` files ignored | Deterministic; `rstrip` strips characters, not a suffix. Hashes are hex so results are identical. |
| `Cache.get` | `raise_exception` flag | `get` (errors with `CacheMiss`) and `get_optional` | Idiomatic Rust. |
| `run_async` / `async_queue` | decorator flags that change the return type | methods `Task::run_async(data)` / `Task::async_queue()` | A flag cannot change a Rust return type. The "both set" `ValueError` is therefore impossible. |
| Scraper input/return types | untyped | input `D: DeserializeOwned`, output `Value` / `DontCache<Value>` / `TaskOutput` | Typed API; cache keys still come from the JSON form. |
| Non-finite floats | `json.dumps(float('inf'))` -> `Infinity` | `py_float_repr` handles them, but `serde_json::Value` cannot hold them | `serde_json` limitation. |
| Integers beyond u64/i64 | arbitrary precision | not representable | `serde_json` without `arbitrary_precision`. |
| `Task failed for input:` | prints Python `repr(data)` | prints strings raw, everything else as JSON | No Python repr in Rust. |
| Tracebacks | `print_exc()` | `{error:?}` on stderr | No Python traceback. |
| Permission-denied on output | prompts and recurses forever | prompts, retries; gives up if stdin is closed | Avoid an infinite loop. |
| Error-log pruning of stray files | `rmtree(ignore_errors=True)` leaves files | same (kept on purpose) | Parity. |
| Output directory creation | created once per process | created on every write | `set_output_directory` after the first write now works. |
| Per-item `timeout` | none | optional `Task::timeout` | New option (§3.1). |
| Navigation wait | `sleep(0.25)` after `Page.navigate`, then poll `readyState` | no fixed sleep; poll `readyState` every 0.1 s | e2e test alternates two pages 5x and always reads the new DOM; saves 250 ms per page. |
| Selector polling | `wait=` polls every 0.5 s | every 0.1 s | Finds late elements up to 0.4 s sooner; extra cost is local CDP round trips. |
| Selector queries | `DOM.getDocument(depth=-1, pierce=true)` on every query | `DOM.getDocument(depth=0)` + `querySelector` + `describeNode` | Python transfers the whole DOM each time (RAM/CPU). Same results for plain CSS selectors; shadow DOM comes in Phase 6a. |
| `Element.click()` | draws a red "flash" dot into the page, then `el.click()` | `el.click()` only | The dot is a detectable DOM mutation and costs 250 ms. |
| `Element.text` | `innerText \|\| textContent` | same | — |
| JS arguments | spliced into the script by string replacement (breaks on quotes) | passed as one escaped JSON string literal | Correctness: arguments containing `'`, `"`, `\` and newlines work (e2e-tested). |
| `Target.createTarget` | passes `enableBeginFrameControl=True` | omitted | The flag is headless-only and stops rendering until a BeginFrame is sent; we do not need it. |
| New-tab tracking | `Target.setDiscoverTargets` keeps every target in a list | on-demand `GET /json/list` (`driver.tabs()`) | No extra domain kept busy; popups are found when asked for. |
| `get()` after `open_link_in_new_tab` | navigates the first tab again (Python quirk) | navigates the current tab | Matches what a user expects. |
| Default screenshot name | timestamp evaluated once at import | evaluated per call | Python's default is a bug. |
| Ctrl-C | `atexit` closes browsers; `KeyboardInterrupt` | built-in handler closes every Chrome, exit code 130 | Same effect; opt out with `launch::disable_signal_handler()`. |
| `tiny_profile` / `profile` JSON | `json.dump(indent=4)` | same bytes (via `bt::write_json`) | — |
| Credentialed proxy / WebRTC / geo-sync | local `proxy-chain` forwarder | `Error::Unimplemented` until Phase 4 | See PROGRESS.md. |
| `@browser` driver leak on `NotFoundException` with `reuse_driver` | driver is left open (not returned to the pool, never closed) | driver is closed | Python leaks a Chrome until exit. |
| `@browser` crash debug pause | `if headless:` uses the raw option (always truthy when it is a function) | uses the value evaluated for that item | Python bug. |
| `@browser` driver start failure | `Driver(...)` raises outside the retry `try` (no retry, whole run aborts) | same | Parity, intentionally kept. |
| Scraper signature | `def f(driver, data[, metadata])` | `async fn(&Driver, D)` via `Browser::scraper`, or `Browser::owned` with an owned `Driver` handle for closures | A closure's future cannot borrow its argument on stable Rust. |
| `run_async` / `async_queue` | decorator flags | methods (same as `@task`) | See the `@task` row. |
| Debug ports | `random.randint` + bind check | same range, plus a process-wide reservation until Chrome exits | Python can hand two parallel browsers the same port. |
| Local auth proxy | Node `proxy-chain` (`anonymizeProxy`) | in-process raw-tokio forwarder (`gc-proxy`) | No Node sidecar. CLAUDE.md §2 names hyper for this; raw tokio was chosen instead because the forwarder only needs CONNECT + head rewriting, and avoids hyper's per-request allocations (RAM goal). Same behaviour, tested against independent upstreams. |
| Plain-HTTP via the forwarder | proxy-chain keeps connections alive | rewrites each request with `Connection: close` (one authenticated upstream connection per request) | Keeps credentials on every request without a full HTTP/1.1 framing parser; HTTPS (almost all traffic) is unaffected. |
| User-agent override | `Network.setUserAgentOverride` with only the UA string (empties `navigator.userAgentData`) | always sends matching `userAgentMetadata` (+ `platform` for a custom UA) | CLAUDE.md §5.3: UA and client hints must agree. |
| WebRTC | not handled | `ProxyOnly` by default, `Default` is overruled behind a proxy | CLAUDE.md §5.1. |
| Geo-sync | not present | timezone / locale / `Accept-Language` / geolocation follow the proxy exit | CLAUDE.md §5.2. |
| `ProxySource::timeline("proxies.toml")` | n/a | returns `Result<ProxySource>` (needs `?`) | Loading a file can fail. |
| `@request` / `Request` identity | `botasaurus-requests` (Go `tls-client`): random UA/OS per session, random subset of headers | one coherent identity (TLS + HTTP/2 + headers + client hints) of a real Chrome/Firefox version and OS; verified byte-for-byte against the installed Chrome | CLAUDE.md §7 ("headers must match the browser, OS and version"). Python's random header subsets are a fingerprint. |
| `Request` OS | random of windows/mac/linux per session, uniform | weighted 72/20/8 (Windows/Mac/Linux), fixed per `Request` | Matches real desktop traffic. |
| `@request` scraper signature | `def f(request, data[, metadata])` | `async fn(Request, D)` — `Request` by value (a cheap handle) | A closure's future cannot borrow its argument. |
| `Request` connection reuse | a new session per call | shared pool/TLS-session cache, `.isolated()` for per-identity pools (automatic with proxy session / clearance) | Speed and RAM (CLAUDE.md §10), without linking identities. |
| `Response.text` | requests' encoding guess | charset from `Content-Type`, UTF-8 default (invalid bytes become U+FFFD) | — |
| Response size | unbounded | 256 MiB cap, configurable | RAM safety. |
| `IPUtils.get_ip` | retries forever | 5 rounds then an error | No infinite loop. |
| `IPUtils` cache file | inside the package dir | `botasaurus_storage.json` in the cwd | A Rust crate has no writable package dir. |
| `Sitemap(...)` | network I/O in `__init__` | `Sitemap::new(...).await` | Async. |
| `Sitemap` cache of revisited sitemaps | caches `[]` for a sitemap seen twice in one run (can overwrite the real result) | never caches that shortcut | Python bug. |
| `Sitemap` gzip detection | `.gz` suffix or `gzip` content type | same, plus gzip magic bytes win over headers | Python raises when the HTTP layer already inflated a `Content-Encoding: gzip` body. |
| `Links.get()` / `Sitemap.links()` result | `list[str]` | `Vec<Option<String>>` | An extractor can yield `None` (Python keeps it too). |
| `cl.select` etc. | dynamic Python values | `serde_json::Value`, `Key::{Name, Index}` | Rust typing; behaviour pinned by 186 golden calls. |
| Non-ASCII digits in `extract_number(s)` | all Unicode `Nd` | the ~35 most common digit blocks | Table-based, no extra dependency. |
| Dead temp-profile sweep | deletes any `<tmp>/bota/<port>_*` whose port has no Chrome | additionally skips profiles claimed by a live config and anything younger than 60 s | Python's version can delete a starting browser's profile (race found by our concurrency test). |
| `get_bounding_rect_with_iframe_offset` | adds the iframe element's rect to the element's rect (for every iframe) | adds the host's **content-box origin** only for out-of-process (cross-site) iframes; for same-process iframes `DOM.getContentQuads` is already top-level | Python double-counts / ignores border+padding in some cases; ours is checked with real mouse events and a DOM ground truth. |
| Iframes | `IframeElement` (in-process) vs `IframeTab` (own target) are different classes | one `Element`; selection inside it works for both, picking the target automatically | Same capability, one type. |
| `get_shadow_root` | waits for the host to have height, then hit-tests a point (`get_element_at_point`), falling back to `first_shadow_root` | `DOM.describeNode(pierce)` → the real shadow root (open **or** closed), no layout needed | Works for hidden/zero-height hosts; no coordinate guess. Returns `None` when there is no root. |
| Text finders | no de-duplication of results | de-duplicated by node; page level uses `DOM.performSearch` (same as Python), element/iframe/shadow level walks text nodes | Python can return the same element twice. |
| Selector polling | `wait_for_result` sleeps 0.5 s | 0.1 s | Finds elements sooner (same as Phase 2 `POLL`). |
| `select_option` when the option is missing | `AttributeError: NoneType` | `ElementWithSelectorNotFound` | Clear error instead of a crash. |
| `get_all_links` / `get_all_image_links` selector | `selector if selector else "a[href]"` | same (`None`/empty → default) | Parity. `get_link`/`get_image_link` require a selector, as in Python. |
| `get_js_variable` | `js_dumps` (deep-serialises non-JSON values) | returns the JSON-serialisable value of the expression | Covers objects/arrays/primitives; exotic values (functions, DOM nodes) are not serialised. |
| `LocalStorage.set_item/get_item/...` | script built with `str.format` (breaks on quotes) | arguments passed as JSON | Python breaks on `'` in keys/values. |
| `driver.requests` | URLs/arguments spliced into JS text | passed as JSON args; cookies split at the first `=` only | Python breaks on quotes and truncates cookie values containing `=`. |
| `get_many_simultaneous` | never awaits its workers, always returns empty results (upstream bug) | worker pool with the documented semantics (valid = 200/404; any other HTTP status stops that worker and the URL goes to `errors_links`; network errors continue) | The Python function cannot work as written. |
| `download_file` | returns immediately after triggering the download | waits until the file exists (120 s cap) and returns its path | Callers can use the file right away. |
| `download_file(url, filename)` arguments | spliced into JS | JSON args | Quotes in names/URLs. |
| Element click flash | draws a red flash dot into the page | not drawn | A detectable DOM mutation (§4.5). Human-mode cursor overlay comes with 6b. |
| `Driver.type(...)` | `type` | `type_text` | `type` is a Rust keyword. |
| `before_request_sent` / `after_response_received` handlers | `handler(request_id, request, event)` | `Fn(&str, &Value, &Value)` on a background task | A panicking handler is reported and the listener continues (Python re-raises into its event loop). |
| `Responses` | `Responses(driver)` | `driver.responses()`, bound to the tab current at creation | Holding a `Driver` inside the handler task would keep Chrome alive after the user drops it. |
| `collect_response` errors | non-"No data found" `ChromeException` leaves `response` unbound (`UnboundLocalError`) | the error is returned | Python bug. |
| `profiles.json` writes | direct write | write to temp + rename | No half-written file on a crash; content/format identical (golden-tested). |
| `google_get` | `accept_google_cookies` default `False`, state kept per driver | explicit argument; state per driver | Rust has no default arguments. |
| `get_via_this_page` | waits forever for the URL to change | fails with a timeout after `GetOptions::timeout` | No infinite loop. |
| `get_element_at_point` | `DOM.getNodeForLocation` through the main tab | same; returns the deepest node, including inside same-process iframes | Parity. |
| Random tween | picks a tween, then ignores it (`HumanizeMouseTrajectory` reads kwarg `tweening`, the caller passes `tween=`): always `easeOutQuad` | the random tween is used | Upstream bug; CLAUDE.md §4.4.3 asks for the intended behaviour. |
| `screenX/Y` fix | `clientX + window.screenX` / `clientY + window.screenY` | also adds the browser UI offset (`outerHeight − innerHeight`, half of any width difference) | Measured headful: real pointers include the toolbar height, Python's version is off by it. Still a non-native getter (detectable); **open research**: isolated world / X11-level input. |
| Moves while dragging | `button: left` only | also `buttons: 1` | A real drag reports `buttons=1` on every `mousemove`. |
| Move timing | back-to-back `mouseMoved` | same by default; `HumanProfile::event_interval_ms` adds a 125 Hz-like cadence | Extension, off in parity mode. |
| `with_human_mode(driver, f)` | context wrapper that toggles the flag | the cursor is created on demand; the flag only changes `click`/`click_at_point`/`type`/scroll | Same observable behaviour without closures. |
| `click(skip_move=True)` on a point | presses at the cursor's *current* position (not the point) | same | Parity (Cloudflare's hidden-cursor flow relies on it). |
| Overlay | always on | on when not headless unless `show_cursor` is set | CLAUDE.md §4.4.4: off in headless production runs. |
| `Element.type` | one `char` event per character | same by default; `TypingStyle::Human` in human mode | Extension. |
| `scroll` / `scroll_to_bottom` | `scrollBy({behavior:'smooth'})` | same by default; `ScrollStyle::Wheel` in human mode | Extension. |
| `drag_and_drop(from, to)` with `to=None` | `_click()` | same | Parity. |
| Iframe-relative mouse helpers | `_get_x_y_with_iframe_offset` | `Element::xy_with_iframe_offset` (iframe content-box origin) | See the iframe-offset row above. |
| `get_rayid` | `driver.select(".ray-id code")` with the default 4 s wait (a miss costs 4 s on every poll) | one attempt | Speed; the ray id is already rendered when the iframe exists. |
| Waiting for the widget content | loops forever if the widget never renders | gives up after `CloudflareTimings::content_budget` (60 s) with `CloudflareDetectionException` | A hung scraper is worse than an error. |
| `get_turnstile_parent` | the parent of the *first* matching input | the first parent that has a box (falls back to the first) | Pages with a hidden auto-widget before the visible one (nopecha demo) hang or fail upstream. |
| `get_shadow_root` | hit-tests the element's top-left (so it can return a *descendant's* root) | own root first, otherwise the first root in the subtree (3 levels) | Same observable result for Cloudflare's structure, no layout needed. |
| Widget success / failure | `#success` / `#fail` with an exact inline style | the same, plus the visible "Success!" / "Verification failed|expired" panel, plus a filled response token | Cloudflare now randomises ids; the Python selectors never match. |
| `click_point_restoring_human_behaviour` | calls `move_mouse_to_point(is_jump=True)` without the point (TypeError) | jumps to the point, then clicks without moving | Upstream bug; the coordinate fallback could never run. |
| `ShadowRootClosedException` in the widget flow | raised when the closed root is not reachable | closed roots are reachable through the DOM domain; the exception path is taken when the iframe loaded but its inside cannot be inspected | Same fallback (coordinate click), triggered by the real condition. |
| Child targets (cross-site iframes, workers) | UA/timezone/locale overrides apply to the page only | applied to every child target through auto-attach before it runs | Fixes the `HeadlessChrome` leak inside the Turnstile iframe (see PROGRESS.md). |
| Headless `screen` size | 800×600 | main frame reports ≥ 1920×1080 and never less than the window | A screen smaller than the window is impossible on a desktop. (Cross-site frames still report 800×600.) |
| `bypass_cloudflare` | `bool` | `Option<CloudflareMode>` (`GetOptions::bypass(true | mode)`); driver-level default `cloudflare` | CLAUDE.md §4.3.3. |
| Messages | printed | printed and kept in `Driver::cloudflare_log()` | Testability. |
| Decorators | `@browser(...) def f(driver, data)` — `f(data)` runs it | `#[browser(...)] async fn f(..)` — `f()` returns the configured scraper, `f().run(data).await` runs it | A Rust attribute cannot change a function's signature to "takes the data and runs"; the builder is returned so it can still be tweaked per call. |
| Blocking API | everything is sync | `geocrawler::blocking`: sync mirrors of `Driver`/`Element`, sync-closure runners on `spawn_blocking` | CLAUDE.md §2/§10. `block_on` must not be called from a current-thread runtime's own thread. |
| `run_cdp_command(command)` (Python) | takes a `cdp.*` command object | `run_cdp_command(method, params=None)` | There is no Python `cdp` module here. |
| Python scraper errors | full traceback printed | the exception text printed by the runner; the original exception is re-raised when `raise_exception=True` | The Rust runner owns retry/logging. |
| `soupify` | botasaurus's own wrapper | `BeautifulSoup(html, "html.parser")` (needs `beautifulsoup4`) | Same object type user code expects. |
| Server database | SQLAlchemy: SQLite, Postgres, MySQL | SQLite only | `database_url` for other engines is not ported (listed in PROGRESS.md). |
| Server input validation | `botasaurus-controls` through the `javascript` bridge | the same npm package in one persistent Node process (JSON lines) | No Python↔JS bridge; passthrough with a startup warning if unavailable. |
| Server threads | one thread per task, DB access under SQLAlchemy sessions | tokio tasks, one SQLite connection behind a mutex | Same observable queue behaviour. |
| Server unknown routes | bottle's HTML 404/405 page | JSON `{"message": ...}` | Nothing in the UI/client depends on it. |
| Server failed-task result | the Python traceback | the error text of the Rust runner | No Python traceback exists. |
| `Server.cache` + `DontCache` | `return_dont_cache_as_is=True` | not wired through the wrapped runners yet | Listed in PROGRESS.md. |
