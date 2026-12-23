"""Scripted conversation with a botasaurus-compatible server; prints a normalized transcript (JSON). Usage: scenario.py <base>"""
import json, re, sys, time, urllib.request, urllib.error

BASE = sys.argv[1]
TS = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?")
out = []

def call(method, path, body=None, raw=False, label=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(BASE + path, data=data, method=method, headers={"Content-Type": "application/json"} if data else {})
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            status, headers, payload = r.status, {k.title(): v for k, v in r.headers.items()}, r.read()
    except urllib.error.HTTPError as e:
        status, headers, payload = e.code, {k.title(): v for k, v in e.headers.items()}, e.read()
    rec = {"call": label or f"{method} {path}", "status": status}
    ct = headers.get("Content-Type", "")
    if raw or not ct.startswith("application/json"):
        rec["content_type"] = ct
        rec["disposition"] = headers.get("Content-Disposition")
        if "spreadsheetml" in ct:
            # xlsx bytes differ between writers; compare what a spreadsheet program would show
            import io, zipfile
            z = zipfile.ZipFile(io.BytesIO(payload))
            sheet = re.search(r'<sheet name="([^"]*)"', z.read("xl/workbook.xml").decode()).group(1)
            xml = z.read("xl/worksheets/sheet1.xml").decode()
            shared = re.findall(r"<t[^>]*>([^<]*)</t>", z.read("xl/sharedStrings.xml").decode()) if "xl/sharedStrings.xml" in z.namelist() else []
            rows = []
            for row in re.findall(r"<row[^>]*>(.*?)</row>", xml, re.S):
                cells = []
                for attrs, inner in re.findall(r"<c([^>]*?)(?:/>|>(.*?)</c>)", row, re.S):
                    v = re.search(r"<v>([^<]*)</v>", inner or "")
                    v = v.group(1) if v else None
                    cells.append(shared[int(v)] if 't="s"' in attrs and v is not None else v)
                rows.append(cells)
            rec["body"] = {"sheet": sheet, "rows": rows}
        else:
            rec["body"] = payload.decode("utf-8", "replace") if ct.startswith("text/") else f"<{len(payload)} bytes>"
        parsed = None
    else:
        parsed = json.loads(payload)
        rec["body"] = parsed
    rec["cors"] = headers.get("Access-Control-Allow-Origin")
    out.append(rec)
    return parsed

def wait_done(task_id, timeout=30):
    t = time.time()
    while time.time() - t < timeout:
        r = call_quiet("GET", f"/api/tasks/{task_id}")
        if r["status"] in ("completed", "failed", "aborted"):
            return r
        time.sleep(0.2)
    raise SystemExit(f"task {task_id} did not finish")

def call_quiet(method, path, body=None):
    n = len(out)
    r = call(method, path, body)
    del out[n:]
    return r

call("GET", "/api")
cfg = call("GET", "/api/ui/config")

# errors first (no state)
call("POST", "/api/tasks/create-task-async", {"scraper_name": "nope", "data": {}})
call("POST", "/api/tasks/create-task-async", {"data": {}}, label="no scraper_name, 2 scrapers")
call("POST", "/api/tasks/create-task-async", {"scraper_name": "scrape"}, label="no data")
call("POST", "/api/tasks/create-task-async", {"scraper_name": "scrape", "data": [1]}, label="data not object")
call("POST", "/api/tasks/create-task-async", {"scraper_name": "scrape", "data": {"invalid": True, "queries": ["x"]}}, label="controls validation error")
call("POST", "/api/tasks/create-task-async", [1], label="list of non-dicts")
call("GET", "/api/tasks/999")
call("POST", "/api/tasks/999/results", {})

created = call("POST", "/api/tasks/create-task-async", {"scraper_name": "scrape", "data": {"queries": ["a", "b", "bad"], "count": 5, "fail": True}})
ids = [t["id"] for t in created]
for i in ids:
    wait_done(i)
call("GET", f"/api/tasks/{ids[0]}", label="all task done")
call("GET", f"/api/tasks/{ids[1]}", label="child ok")
call("GET", f"/api/tasks/{ids[3]}", label="child failed")
call("GET", "/api/tasks")
call("GET", "/api/tasks?with_results=false&per_page=2&page=2")
call("GET", "/api/tasks?per_page=0")
call("GET", "/api/tasks?page=abc&per_page=2")

R = f"/api/tasks/{ids[1]}/results"
call("POST", R, {})
call("POST", R, {"page": 2, "per_page": 2})
call("POST", R, {"sort": "price_numeric_ascending_sort"})
call("POST", R, {"sort": "no_sort"})
call("POST", R, {"sort": "bogus"})
call("POST", R, {"filters": {"price_min_number_input": 3, "active_is_true_checkbox": True}})
call("POST", R, {"filters": {"name_search_text_input": " A-3 "}})
call("POST", R, {"filters": {"active_bool_select_dropdown": "no"}})
call("POST", R, {"filters": {"name_multi_select_dropdown": ["A-1", "a-2"]}})
call("POST", R, {"filters": {"name_single_select_dropdown": "a-1"}})
call("POST", R, {"filters": "x"})
call("POST", R, {"view": "overview"})
call("POST", R, {"view": "tags", "per_page": 3})
call("POST", R, {"view": "nope"})
call("POST", R, {"page": 0})
call("POST", R, {"page": "x"})
call("POST", R, "notadict", label="results body not object")
A = f"/api/tasks/{ids[0]}/results"
call("POST", A, {})
call("POST", A, {"per_page": 4, "page": 2})
call("POST", A, {"sort": "name_alphabetic_ascending_sort", "view": "overview", "per_page": 7})
call("POST", A, {"view": "tags", "per_page": 5, "page": 2})
D = f"/api/tasks/{ids[0]}/download"
call("POST", D, {"format": "json"})
call("POST", D, {"format": "csv"})
call("POST", D, {"format": "csv", "view": "overview", "sort": "name_alphabetic_ascending_sort"})
call("POST", D, {"format": "excel"})
call("POST", D, {"format": "xml"})
call("POST", D, {"convert_to_english": "x"})
call("POST", f"/api/tasks/{ids[3]}/download", {"format": "json"}, label="download failed task")

# UI
call("GET", "/api/ui/tasks")
call("GET", "/api/ui/tasks?page=2")
call("GET", "/api/ui/tasks?page=-1")
call("POST", f"/api/ui/tasks/{ids[0]}/results", {})
call("POST", f"/api/ui/tasks/{ids[0]}/results?force_apply_first_view=true", {"per_page": 3})
call("POST", f"/api/ui/tasks/{ids[1]}/results", {"filters": {"price_min_number_input": 4}})
call("POST", "/api/ui/tasks/is-any-task-updated", {"pending_task_ids": [], "progress_task_ids": [], "all_tasks": [{"id": ids[0], "result_count": 0}]})
call("POST", "/api/ui/tasks/is-any-task-updated", {"pending_task_ids": [], "progress_task_ids": [], "all_tasks": [{"id": ids[0], "result_count": 9999}]})
call("POST", "/api/ui/tasks/is-any-task-updated", {"pending_task_ids": "x"})
call("POST", "/api/ui/tasks/is-task-updated", {"task_id": ids[1], "last_updated": "2000-01-01T00:00:00", "status": "completed"})
call("POST", "/api/ui/tasks/is-task-updated", {"task_id": ids[1], "last_updated": "2999-01-01T00:00:00", "status": "completed"})
call("POST", "/api/ui/tasks/is-task-updated", {"task_id": ids[1], "last_updated": "2999-01-01T00:00:00", "status": "pending"})
call("POST", "/api/ui/tasks/is-task-updated", {"task_id": ids[1], "last_updated": "garbage", "status": "x"})
call("POST", "/api/ui/tasks/is-task-updated", {"task_id": 4242, "last_updated": "2000-01-01T00:00:00", "status": "x"})

# sync, plain scraper
call("POST", "/api/tasks/create-task-sync", {"scraper_name": "plain", "data": {"x": 1}})
call("POST", "/api/tasks/create-task-sync", [{"scraper_name": "plain", "data": {"x": 2}}, {"scraper_name": "plain", "data": {"x": 3}}], label="sync list")
call("POST", "/api/tasks/create-task-async", [{"scraper_name": "plain", "data": {"x": 4}}, {"scraper_name": "plain", "data": {"x": 5}}], label="async list")
time.sleep(1.5)
call("GET", "/api/tasks?with_results=false")

# split with zero items; sort ids stable
r = call("POST", "/api/tasks/create-task-async", {"scraper_name": "scrape", "data": {"queries": []}}, label="empty split")

# abort / delete
more = call("POST", "/api/tasks/create-task-async", {"scraper_name": "scrape", "data": {"queries": ["z1", "z2"], "count": 2}})
for t in more: wait_done(t["id"])
child = more[1]["id"]
call("DELETE", f"/api/tasks/{child}", label="delete one child")
call("GET", f"/api/tasks/{more[0]['id']}", label="all task after child delete")
call("PATCH", f"/api/tasks/{more[2]['id']}/abort", label="abort finished child (remaining one)")
call("POST", "/api/tasks/bulk-delete", {"task_ids": [ids[3]]})
call("POST", "/api/tasks/bulk-abort", {"task_ids": []}, label="bulk abort empty")
call("POST", "/api/tasks/bulk-abort", {"task_ids": ["x"]}, label="bulk abort bad")
call("PATCH", f"/api/ui/tasks?page=1", {"action": "delete", "task_ids": [ids[2]]})
call("PATCH", f"/api/ui/tasks?page=x", {"action": "delete", "task_ids": [1]})
call("PATCH", f"/api/ui/tasks?page=1", {"action": "explode", "task_ids": [1]})
call("DELETE", f"/api/tasks/{ids[0]}", label="delete all task")
call("GET", "/api/ui/tasks", label="final ui list")
call("OPTIONS", "/api/tasks", label="cors preflight")

# normalize
def norm(v):
    if isinstance(v, dict):
        return {k: ("<dur>" if k == "duration" and x is not None else "<error>" if k == "result" and isinstance(x, str) else norm(x)) for k, x in v.items()}
    if isinstance(v, list):
        return [norm(x) for x in v]
    if isinstance(v, str):
        return TS.sub("<ts>", v)
    return v
print(json.dumps(norm(out), indent=1, sort_keys=False))
