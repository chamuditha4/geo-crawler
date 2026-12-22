"""Golden `profiles.json` written by the REAL Python `botasaurus_driver/profile.py` (Python 3.10.12, reference clone in
reference/). Timestamps are masked as TS. Run from the repo root:  python3 tests/fixtures/gen/gen_profiles.py
"""
import os, re, sys, tempfile, types

R = os.path.abspath("reference/botasaurus-driver/botasaurus_driver")
pkg = types.ModuleType("botasaurus_driver"); pkg.__path__ = [R]; sys.modules["botasaurus_driver"] = pkg
from botasaurus_driver.profile import Profiles, Profile

out = os.path.abspath("tests/fixtures/profiles_golden.json")
with tempfile.TemporaryDirectory() as d:
    os.chdir(d)
    Profiles.set_profile("alice", {"name": "A", "n": 1})
    p = Profile("alice"); p["extra"] = {"x": [1, 2]}; p["unicode"] = "é\u00fc"
    Profiles.set_profile("bob", {"created_at": "2020-01-01T00:00:00.000001", "k": "v"})
    Profiles.set_profile("carol", {"z": None})
    Profiles.delete_profile("carol")
    text = open("profiles.json").read()
masked = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?", "TS", text)
open(out, "w").write(masked)
print(masked)
