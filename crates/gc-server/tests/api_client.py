"""Drives the Rust server with the REAL `botasaurus_api` client (reference/botasaurus/botasaurus_api). Exit code 0 = all assertions held.
Usage: api_client.py <reference botasaurus dir> <base url>"""
import sys, json, csv, io, time
sys.path.insert(0, sys.argv[1] + "/botasaurus_api")
from botasaurus_api import Api, ApiException

api = Api(sys.argv[2], create_response_files=False)

t = api.create_sync_task({"queries": ["a", "b"], "count": 3}, scraper_name="scrape")
assert isinstance(t, list) and t[0]["is_all_task"] and t[0]["status"] == "completed", t[0]
assert t[0]["result_count"] == 6 and len(t[0]["result"]) == 6, t[0]
assert [c["task_name"] for c in t[1:]] == ["Task a", "Task b"]

p = api.create_sync_task({"x": 1}, scraper_name="plain")
assert p["result"] == [{"echo": {"x": 1}}] and p["status"] == "completed", p

ts = api.create_sync_tasks([{"data": {"x": 2}, "scraper_name": "plain"}] if False else [{"x": 2}, {"x": 3}], scraper_name="plain")
assert [x["result"][0]["echo"]["x"] for x in ts] == [2, 3], ts

a = api.create_async_task({"x": 9}, scraper_name="plain")
assert a["status"] in ("pending", "in_progress", "completed")
for _ in range(100):
    g = api.get_task(a["id"])
    if g["status"] == "completed":
        break
    time.sleep(0.1)
assert g["result"] == [{"echo": {"x": 9}}], g

page = api.get_tasks(page=1, per_page=2, with_results=False)
assert page["count"] >= 5 and len(page["results"]) == 2 and page["next"] == {"page": 2, "per_page": 2, "with_results": False}, page
assert "result" not in page["results"][0]

all_id = t[0]["id"]
r = api.get_task_results(all_id, filters={"price_min_number_input": 1.5}, sort="price_numeric_ascending_sort", per_page=2)
assert [x["price"] for x in r["results"]] == [1.5, 1.5] and r["count"] == 4 and r["total_pages"] == 2, r
v = api.get_task_results(all_id, view="overview", per_page=100)
assert set(v["results"][0]) == {"name", "price", "label", "kk"}, v["results"][0]

body, name = api.download_task_results(all_id, format="csv", sort="name_alphabetic_ascending_sort")
rows = list(csv.DictReader(io.StringIO(body.decode())))
assert name == f"all-task-{all_id}.csv" and [x["name"] for x in rows] == sorted(x["name"] for x in rows) and len(rows) == 6, (name, rows[:2])
body, name = api.download_task_results(all_id, format="json")
assert len(json.loads(body)) == 6 and name.endswith(".json")
body, name = api.download_task_results(all_id, format="excel")
assert body[:2] == b"PK" and name.endswith(".xlsx")

try:
    api.get_task_results(all_id, sort="nonsense")
    raise SystemExit("an invalid sort must raise")
except ApiException as e:
    assert "Invalid sort" in str(e), e
try:
    api.get_task(987654)
    raise SystemExit("a missing task must raise")
except ApiException as e:
    assert "not found" in str(e).lower(), e

api.delete_task(t[1]["id"])
assert api.get_task(all_id)["result_count"] == 3
api.abort_tasks(*[x["id"] for x in ts])
api.delete_tasks(all_id, p["id"])
try:
    api.get_task(all_id)
    raise SystemExit("deleted")
except ApiException:
    pass
print("ok")
