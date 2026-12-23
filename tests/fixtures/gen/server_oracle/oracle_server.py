"""Runs the REAL botasaurus_server (reference) with a stubbed Node controls adapter, as the Rust server's oracle."""
import os, sys, json, time, tempfile
# Usage (Python 3.10+ with bottle, sqlalchemy, casefy, ndjson, joblib, xlsxwriter, unidecode installed):
#   python oracle_server.py            # serves http://127.0.0.1:8000 from a scratch directory
#   python scenario.py http://127.0.0.1:8000 > ../../server_oracle_transcript.json
HERE = os.path.dirname(os.path.abspath(__file__))
R = os.environ.get("BOTASAURUS_REFERENCE") or os.path.abspath(os.path.join(HERE, "../../../../reference/botasaurus"))
sys.path[:0] = [R, f"{R}/botasaurus_server"]
os.chdir(tempfile.mkdtemp(prefix="gc-oracle-"))
os.makedirs("backend/inputs", exist_ok=True)
open("backend/inputs/scrape.js", "w").write("function getInput(controls){}")
open("backend/inputs/plain.js", "w").write("function getInput(controls){}")

import botasaurus_server.controls_adapter as ca

class _R:
    def __init__(self, v): self.v = v
    def valueOf(self): return self.v
class StubControls:
    def getBackendValidationResult(self, data, timeout=300):
        errors = {"q": ["q is required"]} if data.get("invalid") else {}
        return _R({"errors": errors, "data": data, "metadata": data.get("meta", {}) if isinstance(data.get("meta"), dict) else {}})
ca.ControlsAdapter.createControls = staticmethod(lambda js: StubControls())

from botasaurus.task import task
from botasaurus_server.server import Server
from botasaurus_server.filters import *
from botasaurus_server.sorts import *
from botasaurus_server.views import *

@task
def scrape(data):
    q = data["q"]
    time.sleep({"b": 0.4, "z2": 0.4, "bad": 0.8}.get(q, 0))
    if data.get("fail"):
        raise ValueError("scrape failed")
    return [{"name": f"{q}-{i}", "n": i, "price": i * 1.5, "active": i % 2 == 0, "tags": ["a", "b"], "info": {"k": i}} for i in range(data.get("count", 5))]

@task
def plain(data):
    return {"echo": data}

Server.add_scraper(
    scrape,
    create_all_task=True,
    split_task=lambda d: [{"q": x, "count": d.get("count", 5), "fail": d.get("fail") and x == "bad"} for x in d["queries"]],
    get_task_name=lambda d: f"Task {d['q']}",
    filters=[MinNumberInput("price"), MaxNumberInput("price"), IsTrueCheckbox("active"), SearchTextInput("name"), BoolSelectDropdown("active"),
             MultiSelectDropdown("name", options=[{"value": "a-1", "label": "A1"}, {"value": "a-2", "label": "A2"}]),
             SingleSelectDropdown("name", options=[{"value": "a-1", "label": "A1"}])],
    sorts=[NumericAscendingSort("price"), NumericDescendingSort("price", is_default=True), AlphabeticAscendingSort("name"), TrueFirstSort("active")],
    views=[View("Overview", [Field("name"), Field("price", map=lambda v, r: v * 2), CustomField("label", lambda r: r["name"].upper()),
                             ExpandDictField("info", [Field("k", output_key="kk")])]),
           View("Tags", [Field("name"), ExpandListField("tags", [CustomField("tag", lambda item, rec: item.upper())])])],
    remove_duplicates_by="name",
)
Server.add_scraper(plain)
Server.configure(title="T", header_title="H", description="D", right_header={"text": "r", "link": "l"}, readme="R")
Server.set_rate_limit(task=5)

from botasaurus_server.app import run_backend
if __name__ == "__main__":
    run_backend()
