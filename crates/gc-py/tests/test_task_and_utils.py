import os

import pytest

from geocrawler import Cache, DontCache, bt, cl, task


def test_task_single_list_and_default_data():
    @task(output=None)
    def double(data):
        return data * 2

    assert double(21) == 42
    assert double([1, 2, 3]) == [2, 4, 6]
    assert double(data=4) == 8

    @task(output=None, data=[1, 2])
    def with_default(data):
        return data + 1

    assert with_default() == [2, 3]


def test_output_file_matches_botasaurus_layout(in_tmp_cwd):
    @task
    def scrape_heading_task(data):
        return {"heading": "Hi"}

    scrape_heading_task()
    assert bt.read_json("scrape_heading_task.json") == {"heading": "Hi"}
    assert (in_tmp_cwd / "output" / "scrape_heading_task.json").is_file()


def test_cache_dont_cache_and_override_per_call():
    calls = []

    @task(output=None, cache=True)
    def f(data):
        calls.append(data)
        return {"v": data}

    assert f(1) == f(1) == {"v": 1}
    assert calls == [1]
    assert Cache.has("f", 1) and Cache.get("f", 1) == {"v": 1}
    f(1, cache="REFRESH")
    assert calls == [1, 1]

    @task(output=None, cache=True)
    def nc(data):
        return DontCache({"x": data})

    assert nc(5) == {"x": 5}
    assert not Cache.has("nc", 5)


def test_retry_and_errors():
    attempts = []

    @task(output=None, max_retry=2, retry_wait=0.01)
    def flaky(data):
        attempts.append(1)
        if len(attempts) == 1:
            raise RuntimeError("first")
        return "ok"

    assert flaky(1) == "ok" and len(attempts) == 2

    @task(output=None, raise_exception=True)
    def boom(data):
        raise ValueError("kaboom")

    with pytest.raises(ValueError, match="kaboom"):
        boom(1)

    @task(output=None, close_on_crash=True)
    def swallowed(data):
        raise ValueError("x")

    assert swallowed(1) is None


def test_metadata_parameter():
    @task(output=None)
    def with_meta(data, metadata):
        return data + metadata["add"]

    assert with_meta([1, 2], metadata={"add": 10}) == [11, 12]


def test_unknown_and_unsupported_options_raise():
    with pytest.raises(TypeError, match="bogus"):
        task(bogus=1)(lambda d: d)(1)
    with pytest.raises(NotImplementedError):
        task(cache_storage=object())(lambda d: d)(1)


def test_bt_cl_roundtrips(in_tmp_cwd):
    rows = [{"a": 1, "b": {"x": [1, 2]}}, {"a": 2, "c": "é"}]
    bt.write_csv(rows, "rows", False)
    assert [r["a"] for r in bt.read_csv("rows")] == ["1", "2"]  # csv.DictReader semantics: strings
    assert cl.snakecase("getHTTPResponse2xx") == "get_h_t_t_p_response_2_xx"  # the real cl.py output (golden-tested)
    assert cl.extract_emails("x a@b.co y") == ["a@b.co"]
    assert cl.extract_numbers("1, 2.5 and 3") == [1, 2.5, 3]
    assert cl.join_link("https://a.com/x/", "y") == "https://a.com/x/y"
    with pytest.raises(TypeError):
        bt.write_json(object(), "x", False)


def test_run_async_returns_a_handle():
    import time

    @task(output=None, run_async=True)
    def slow(data):
        time.sleep(0.3)
        return data

    a, b = slow(1), slow(2)
    assert not a.is_completed()
    assert (a.get(), b.get()) == (1, 2)
    assert a.is_completed()


def test_async_queue_dedupes_orders_flattens_and_rejects_put_after_get(in_tmp_cwd):
    seen = []

    @task(async_queue=True, output="queued")
    def work(data, metadata):
        seen.append((data, metadata))
        return [data * 10]

    q = work()
    q.put([1, 2, 2], metadata="m1")
    q.put([2, 3], metadata="m2")  # 2 is a duplicate by value
    q.put(4)
    assert q.get() == [10, 20, 30, 40]
    assert sorted(d for d, _ in seen) == [1, 2, 3, 4]
    assert bt.read_json("queued.json") == [10, 20, 30, 40]
    with pytest.raises(RuntimeError):
        q.put(5)
