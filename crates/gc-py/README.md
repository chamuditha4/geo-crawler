# geocrawler (Python)

Drop-in replacement for the Botasaurus Python API, backed by the Rust implementation. Change only the import line:

```python
from geocrawler import browser, request, task, Driver, Request, soupify   # was: from botasaurus...
# or the original paths: from geocrawler.browser import browser, Driver; from geocrawler.request import request, Request
```

Build / test (needs `pip install maturin pytest beautifulsoup4`, Chrome for the browser tests):

```bash
python -m venv .venv && . .venv/bin/activate
maturin develop            # builds crates/gc-py (extension module) and installs it editable
pytest crates/gc-py/tests
```
