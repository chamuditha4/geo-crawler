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
