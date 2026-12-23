"""`@browser`, `@request`, `@task`: Python-side decorators over the native Rust runner.

Calling a decorated function works like botasaurus: `f()`, `f(data)`, `f(data=...)`, `f(data, metadata=...)`, and any
option can be overridden per call (`f(data, parallel=2, cache=True)`). A per-call override builds a one-off scraper.
"""
import functools
import inspect
import json
import queue
import threading
from concurrent.futures import ThreadPoolExecutor

from . import _native

_NO_DATA = object()


class AsyncResult:
    """Python: the handle returned by `run_async=True`; `.get()` waits, `.is_completed()` polls."""

    def __init__(self, future):
        self._future = future

    def get(self):
        return self._future.result()

    def is_completed(self):
        return self._future.done()


_pool = ThreadPoolExecutor(max_workers=32, thread_name_prefix="geocrawler-async")


class AsyncQueueResult:
    """Python: `async_queue=True` — `.put(items, metadata=None)` schedules work, `.get()` finishes and returns everything.

    Items are de-duplicated by value (`get_unique`), processed one `put` at a time in order (each `put` honours the
    scraper's `parallel`), and the results are flattened one level.
    """

    def __init__(self, decorated, options):
        self._decorated = decorated
        self._options = options
        self._queue = queue.Queue()
        self._seen = set()
        self._closed = False
        self._original = []
        self._results = []
        self._error = None
        self._worker = threading.Thread(target=self._loop, daemon=True, name="geocrawler-queue")
        self._worker.start()

    def put(self, items, metadata=_NO_DATA):
        if self._closed:
            raise RuntimeError("Cannot put items after get() was called")
        is_list = isinstance(items, (list, tuple))
        seq = list(items) if is_list else [items]
        fresh = []
        for it in seq:
            key = json.dumps(it, sort_keys=False, default=str)
            if key not in self._seen:
                self._seen.add(key)
                fresh.append(it)
        if not fresh:
            return
        self._queue.put((fresh if is_list else fresh[0], is_list, metadata))

    def _loop(self):
        while True:
            job = self._queue.get()
            if job is None:
                return
            if self._error is not None:
                continue
            item, is_list, metadata = job
            opts = dict(self._options)
            if metadata is not _NO_DATA:
                opts["metadata"] = metadata
            scraper = self._decorated._build(opts)
            try:
                result = scraper.run(item, True)
            except BaseException as e:  # surfaced by get()
                self._error = e
                continue
            finally:
                scraper.close()
            self._original.extend(item if is_list else [item])
            if is_list and isinstance(result, list):
                self._results.extend(result)
            else:
                self._results.append(result)

    def get(self):
        if self._closed:
            raise RuntimeError("get() was already called")
        self._closed = True
        self._queue.put(None)
        self._worker.join()
        if self._error is not None:
            raise self._error
        flat = []
        for r in self._results:
            flat.extend(r) if isinstance(r, list) else flat.append(r)
        self._write_output(flat)
        return flat

    def _write_output(self, results):
        out = self._options.get("output", "default")
        if out is None:
            return
        if callable(out):
            out(self._original, results)
            return
        from . import bt

        name = self._decorated._fn.__name__ if out == "default" else out
        formats = self._options.get("output_formats") or ["JSON"]
        for f in ([formats] if isinstance(formats, str) else formats):
            {"JSON": bt.write_json, "CSV": bt.write_csv, "EXCEL": bt.write_excel}[f.upper()](results, name)


class _Decorated:
    def __init__(self, kind, fn, options):
        self._kind = kind
        self._fn = fn
        self._options = dict(options)
        self._scraper = None
        functools.update_wrapper(self, fn)

    def _build(self, options):
        try:
            n_params = len(inspect.signature(self._fn).parameters)
        except (TypeError, ValueError):
            n_params = 2
        needs = {"browser": 3, "request": 3, "task": 2}[self._kind]
        return _native.Scraper(self._kind, self._fn, self._fn.__name__, options, n_params >= needs)

    def __call__(self, *args, **kwargs):
        data = kwargs.pop("data", _NO_DATA)
        metadata = kwargs.pop("metadata", _NO_DATA)
        if args:
            if data is not _NO_DATA:
                raise TypeError("data was given both positionally and as a keyword")
            data, args = args[0], args[1:]
        if args:
            if metadata is not _NO_DATA:
                raise TypeError("metadata was given both positionally and as a keyword")
            metadata, args = args[0], args[1:]
        if args:
            raise TypeError("too many positional arguments")
        options = dict(self._options)
        options.update(kwargs)
        run_async = options.pop("run_async", False)
        async_queue = options.pop("async_queue", False)
        if async_queue:
            return AsyncQueueResult(self, options)
        if run_async:
            return AsyncResult(_pool.submit(self._call_sync, data, metadata, kwargs, options))
        return self._call_sync(data, metadata, kwargs, options)

    def _call_sync(self, data, metadata, kwargs, options):
        if metadata is not _NO_DATA:
            options["metadata"] = metadata
        if data is _NO_DATA and options.get("data") is None:
            has_data = False
        elif data is _NO_DATA:
            has_data = False  # the `data` option is used by the runner
        else:
            has_data = True
        if kwargs or metadata is not _NO_DATA or options != self._options:
            scraper = self._build(options)
            try:
                return scraper.run(None if data is _NO_DATA else data, has_data)
            finally:
                scraper.close()
        if self._scraper is None:
            self._scraper = self._build(options)
        return self._scraper.run(None if data is _NO_DATA else data, has_data)

    def close(self):
        """Python: `scraper.close()` — closes pooled drivers."""
        if self._scraper is not None:
            self._scraper.close()


def make_decorator(kind):
    def decorator(_fn=None, **options):
        if _fn is not None and callable(_fn) and not options:
            return _Decorated(kind, _fn, {})
        if _fn is not None and not callable(_fn):
            raise TypeError(f"@{kind} takes only keyword arguments")

        def wrap(fn):
            return _Decorated(kind, fn, options)

        return wrap

    decorator.__name__ = kind
    decorator.__doc__ = f"Python: `@{kind}(...)`."
    return decorator
