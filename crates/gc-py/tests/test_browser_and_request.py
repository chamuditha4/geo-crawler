import pytest

from geocrawler import (
    Driver,
    ElementWithSelectorNotFoundException,
    Request,
    browser,
    request,
    soupify,
)
from geocrawler.window_size import WindowSize

HEADLESS = dict(headless=True, output=None)


def test_readme_browser_example_with_only_the_import_changed(base, in_tmp_cwd):
    # README step 3, verbatim except the URL and the (headless) option needed in CI.
    from geocrawler.browser import browser, Driver  # <- the only changed line

    @browser(headless=True)
    def scrape_heading_task(driver: Driver, data):
        driver.get(base + "/")
        heading = driver.get_text("h1")
        return {"heading": heading}

    scrape_heading_task()
    from geocrawler import bt

    assert bt.read_json("scrape_heading_task.json") == {"heading": "Hello Geo"}


def test_readme_request_example(base):
    from geocrawler.request import request, Request
    from geocrawler.soupify import soupify

    @request(output=None)
    def scrape_heading_task(request: Request, data):
        response = request.get(base + "/")
        soup = soupify(response)
        return {"heading": soup.find("h1").get_text()}

    assert scrape_heading_task() == {"heading": "Hello Geo"}


def test_driver_api_and_elements(base):
    @browser(**HEADLESS)
    def go(driver: Driver, data):
        driver.get(base + "/")
        assert driver.title == "Home" and driver.current_url == base + "/"
        assert driver.get_text("h1") == "Hello Geo"
        assert driver.count("li.i") == 3
        items = driver.select_all("li.i")
        assert [i.text for i in items] == ["1", "2", "3"] and items[0].tag_name == "li"
        driver.type("#name", "alice")
        driver.click("#btn")
        assert driver.get_text("#out") == "clicked:alice"
        el = driver.select("#next")
        assert el.href == "/b" and el.attributes["id"] == "next"
        assert el.parent().tag_name == "body"
        assert driver.select("#nope", None) is None
        assert driver.get_all_links() == ["/b"]
        assert driver.run_js("return [1, {'a': null}, 'é']") == [1, {"a": None}, "é"]
        assert driver.run_js("return args.x + 1", {"x": 41}) == 42
        driver.local_storage.set_item("k", "v")
        assert driver.local_storage.get_item("k") == "v" and "k" in driver.local_storage
        r = driver.requests.get(base + "/api")
        assert r.status_code == 200 and r.json() == {"hello": "world"}
        driver.get(base + "/b")
        assert driver.get_text("h1") == "B page"
        with pytest.raises(ElementWithSelectorNotFoundException):
            driver.wait_for_element("#nope", 0.3)
        return "done"

    assert go() == "done"


def test_exceptions_map_to_botasaurus_classes_and_must_raise(base):
    @browser(headless=True, output=None, raise_exception=True, must_raise_exceptions=[ElementWithSelectorNotFoundException], max_retry=3)
    def fail(driver, data):
        driver.get(base + "/")
        driver.wait_for_element("#nope", 0.2)

    attempts = []
    with pytest.raises(ElementWithSelectorNotFoundException):
        fail()


def test_parallel_browsers_keep_input_order(base):
    @browser(**HEADLESS, parallel=2)
    def title(driver, data):
        driver.get(base + data)
        return driver.title

    assert title(["/", "/b", "/"]) == ["Home", "B", "Home"]


def test_per_call_override_and_metadata(base):
    @browser(**HEADLESS)
    def heading(driver, data, metadata):
        driver.get(base + data)
        return [driver.get_text("h1"), metadata]

    assert heading("/b", metadata="m") == ["B page", "m"]


def test_request_api(base):
    r = Request()
    resp = r.get(base + "/api", params={"q": 1})
    assert resp.ok and resp.status_code == 200 and resp.json() == {"hello": "world"}
    assert resp.headers["content-type"].startswith("application/json")
    assert isinstance(resp.content, bytes)
    posted = r.post(base + "/echo", json={"a": 1})
    assert posted.json()["content_type"].startswith("application/json")
    assert r.get(base + "/missing").status_code == 404
    with pytest.raises(Exception):
        r.get(base + "/missing").raise_for_status()
    with pytest.raises(TypeError):
        r.get(base + "/", bogus=1)


def test_element_extras_human_mode_and_callbacks(base):
    from geocrawler import Driver as D

    @browser(**HEADLESS, human_mode=True)
    def extras(driver: D, data):
        driver.get(base + "/")
        link = driver.select("#next")
        assert link.get_parent_which_satisfies(lambda e: e.tag_name == "body").tag_name == "body"
        assert driver.is_human_mode_enabled
        driver.click("#btn")  # a real human-curve click
        assert driver.get_text("#out") == "clicked:"
        seen = []
        driver.before_request_sent(lambda rid, req, ev: seen.append(req["url"]))
        driver.get(base + "/b")
        import time

        time.sleep(0.3)
        assert any(u.endswith("/b") for u in seen)
        assert driver.get_bot_detected_by() is None
        return True

    assert extras() is True
